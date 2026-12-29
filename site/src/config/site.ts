export const SITE_URL =
  import.meta.env.PUBLIC_SITE_URL || "https://orbitkernel.dev";

export const CLOUD_PORTAL_URL =
  import.meta.env.PUBLIC_CLOUD_PORTAL_URL || "/app/";

export const CLOUD_DOCS_URL =
  import.meta.env.PUBLIC_CLOUD_DOCS_URL ||
  `${CLOUD_PORTAL_URL.replace(/\/+$/, "")}/docs`;

export function buildCloudUrl(
  path = "/",
  params?: Record<string, string | number | undefined>,
): string {
  const base = CLOUD_PORTAL_URL.replace(/\/+$/, "");
  const cleanPath = path.startsWith("/") ? path : `/${path}`;
  const isRelative = base.startsWith("/");
  const url = isRelative
    ? new URL(`${base}${cleanPath}`, "https://orbit.local")
    : new URL(`${base}${cleanPath}`);
  if (params) {
    for (const [k, v] of Object.entries(params)) {
      if (v !== undefined && v !== "") {
        url.searchParams.set(k, String(v));
      }
    }
  }
  return isRelative ? `${url.pathname}${url.search}${url.hash}` : url.toString();
}

export const PUBLIC_SITE_CONFIG_URL =
  import.meta.env.PUBLIC_SITE_CONFIG_URL || "";

export const API_BASE_URL =
  import.meta.env.PUBLIC_API_BASE_URL || "https://api.orbitkernel.dev";

export const LEGAL_BRAND_NAME = "ORBIT";

export const LEGAL_ENTITY_NAME =
  import.meta.env.PUBLIC_LEGAL_ENTITY_NAME || "ORBIT Systems";

export const REGISTERED_ADDRESS =
  import.meta.env.PUBLIC_REGISTERED_ADDRESS ||
  "Bhubaneswar, Odisha 751001, India";

export const SUPPORT_PHONE =
  import.meta.env.PUBLIC_SUPPORT_PHONE || "Available via support@orbitkernel.dev";

export const CONTACT_EMAIL =
  import.meta.env.PUBLIC_CONTACT_EMAIL || "support@orbitkernel.dev";

export const LEGAL_EMAIL =
  import.meta.env.PUBLIC_LEGAL_EMAIL || "legal@orbitkernel.dev";

export const PRIVACY_EMAIL =
  import.meta.env.PUBLIC_PRIVACY_EMAIL || "privacy@orbitkernel.dev";

export const SECURITY_EMAIL =
  import.meta.env.PUBLIC_SECURITY_EMAIL || "security@orbitkernel.dev";

export const GRIEVANCE_OFFICER_NAME =
  import.meta.env.PUBLIC_GRIEVANCE_OFFICER_NAME || "Grievance Officer, ORBIT";

export const GRIEVANCE_OFFICER_EMAIL =
  import.meta.env.PUBLIC_GRIEVANCE_OFFICER_EMAIL || "grievance@orbitkernel.dev";

export const LEGAL_JURISDICTION =
  import.meta.env.PUBLIC_LEGAL_JURISDICTION || "India";

export const GOVERNING_LAW_JURISDICTION =
  import.meta.env.PUBLIC_GOVERNING_LAW_JURISDICTION ||
  "India (Courts of Bhubaneswar, Odisha)";

export const LEGAL_EFFECTIVE_DATE = "December 23, 2026";
export const LEGAL_VERSION = "2026-12-v1";
export const SAC_CODE = "998315";
