import { CloudEnv } from "./types";

export type SignupMode = "open" | "waitlist" | "invite_only";

export interface PlatformSettingsSnapshot {
  signup_mode: SignupMode;
  starter_grant_nano_usd: number;
  inr_per_usd_rate_millis: number;
  min_topup_usd_cents: number;
  min_topup_inr_paise: number;
  razorpay_enabled: boolean;
  dodo_enabled: boolean;
}

const DEFAULT_INR_PER_USD_RATE_MILLIS = 92_830; // ₹92.83 / USD
const CACHE_TTL_MS = 15_000;

const settingsCache = new Map<
  string,
  { expiresAt: number; value: PlatformSettingsSnapshot }
>();

export function clearPlatformSettingsCacheForTest(): void {
  settingsCache.clear();
}

export function defaultPlatformSettings(env: CloudEnv): PlatformSettingsSnapshot {
  const rateRaw = Number(env.INR_PER_USD_RATE ?? "");
  const inrMillis =
    Number.isFinite(rateRaw) && rateRaw > 0
      ? Math.round(rateRaw * 1000)
      : DEFAULT_INR_PER_USD_RATE_MILLIS;

  return {
    signup_mode: "open",
    starter_grant_nano_usd: 0,
    inr_per_usd_rate_millis: inrMillis,
    min_topup_usd_cents: 2500,
    min_topup_inr_paise: 200_000,
    razorpay_enabled: true,
    dodo_enabled: true,
  };
}

export async function getPlatformSettings(
  env: CloudEnv,
  fetchFn: typeof fetch = fetch,
): Promise<PlatformSettingsSnapshot> {
  const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
  const cacheKey = `${base}|${env.INR_PER_USD_RATE ?? ""}`;
  const now = Date.now();
  const cached = settingsCache.get(cacheKey);
  if (cached && cached.expiresAt > now) {
    return cached.value;
  }

  const fallback = defaultPlatformSettings(env);
  try {
    const headers: Record<string, string> = {};
    if (env.ORBIT_ADMIN_API_KEY) {
      headers["x-api-key"] = env.ORBIT_ADMIN_API_KEY;
    }
    const resp = await fetchFn(`${base}/v1/admin/platform-settings`, {
      method: "GET",
      headers,
      signal: AbortSignal.timeout(1500),
    });
    if (!resp.ok) {
      return fallback;
    }
    const raw = (await resp.json().catch(() => null)) as Record<string, unknown> | null;
    if (!raw || typeof raw.inr_per_usd_rate_millis !== "number" || raw.inr_per_usd_rate_millis <= 0) {
      return fallback;
    }

    const signupMode: SignupMode =
      raw.signup_mode === "waitlist" || raw.signup_mode === "invite_only"
        ? raw.signup_mode
        : "open";

    const snapshot: PlatformSettingsSnapshot = {
      signup_mode: signupMode,
      starter_grant_nano_usd:
        typeof raw.starter_grant_nano_usd === "number" && raw.starter_grant_nano_usd >= 0
          ? Math.trunc(raw.starter_grant_nano_usd)
          : fallback.starter_grant_nano_usd,
      inr_per_usd_rate_millis: Math.trunc(raw.inr_per_usd_rate_millis),
      min_topup_usd_cents:
        typeof raw.min_topup_usd_cents === "number" && raw.min_topup_usd_cents > 0
          ? Math.trunc(raw.min_topup_usd_cents)
          : fallback.min_topup_usd_cents,
      min_topup_inr_paise:
        typeof raw.min_topup_inr_paise === "number" && raw.min_topup_inr_paise > 0
          ? Math.trunc(raw.min_topup_inr_paise)
          : fallback.min_topup_inr_paise,
      razorpay_enabled:
        typeof raw.razorpay_enabled === "boolean"
          ? raw.razorpay_enabled
          : fallback.razorpay_enabled,
      dodo_enabled:
        typeof raw.dodo_enabled === "boolean" ? raw.dodo_enabled : fallback.dodo_enabled,
    };

    settingsCache.set(cacheKey, { expiresAt: now + CACHE_TTL_MS, value: snapshot });
    return snapshot;
  } catch {
    return fallback;
  }
}
