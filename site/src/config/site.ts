export const SITE_URL =
  import.meta.env.PUBLIC_SITE_URL || "https://orbit-os.example.com";

export const CLOUD_PORTAL_URL =
  import.meta.env.PUBLIC_CLOUD_PORTAL_URL || "https://cloud.orbit-os.example.com";

export function buildCloudUrl(
  path = "/",
  params?: Record<string, string | number | undefined>,
): string {
  const base = CLOUD_PORTAL_URL.replace(/\/+$/, "");
  const cleanPath = path.startsWith("/") ? path : `/${path}`;
  const url = new URL(`${base}${cleanPath}`);
  if (params) {
    for (const [k, v] of Object.entries(params)) {
      if (v !== undefined && v !== "") {
        url.searchParams.set(k, String(v));
      }
    }
  }
  return url.toString();
}

export const PUBLIC_SITE_CONFIG_URL =
  import.meta.env.PUBLIC_SITE_CONFIG_URL || "";

export const API_BASE_URL =
  import.meta.env.PUBLIC_API_BASE_URL || "https://api.orbit-os.example.com";

export const LEGAL_BRAND_NAME = "ORBIT";

export const LEGAL_ENTITY_NAME =
  import.meta.env.PUBLIC_LEGAL_ENTITY_NAME ||
  "ORBIT Systems (Sole Proprietorship — Update to Registered Legal Entity Name Before Live KYC)";

export const REGISTERED_ADDRESS =
  import.meta.env.PUBLIC_REGISTERED_ADDRESS ||
  "Bhubaneswar, Odisha 751001, India";

export const SUPPORT_PHONE =
  import.meta.env.PUBLIC_SUPPORT_PHONE || "+91-00000-00000";

export const CONTACT_EMAIL =
  import.meta.env.PUBLIC_CONTACT_EMAIL || "support@orbit-os.example.com";

export const LEGAL_EMAIL =
  import.meta.env.PUBLIC_LEGAL_EMAIL || "legal@orbit-os.example.com";

export const PRIVACY_EMAIL =
  import.meta.env.PUBLIC_PRIVACY_EMAIL || "privacy@orbit-os.example.com";

export const SECURITY_EMAIL =
  import.meta.env.PUBLIC_SECURITY_EMAIL || "security@orbit-os.example.com";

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
