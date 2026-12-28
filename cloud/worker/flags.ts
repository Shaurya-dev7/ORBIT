import type { CloudEnv } from "./types";

export type OrbitEnvName = "local" | "staging" | "production";

export interface FeatureFlagDefinition {
  key: string;
  description: string;
  owner: string;
  createdAt: string;
  sunsetDate: string; // ISO YYYY-MM-DD or "permanent-ops-killswitch"
  cleanupPolicy: string;
  defaultValue: boolean;
  scope: "public" | "tenant";
  environments: Record<OrbitEnvName, boolean>;
}

export const FEATURE_FLAG_REGISTRY: readonly FeatureFlagDefinition[] = [
  {
    key: "maintenance_mode",
    description: "Emergency read-only kill switch displaying maintenance banner in Cloud Portal.",
    owner: "platform-sre",
    createdAt: "2026-12-01",
    sunsetDate: "permanent-ops-killswitch",
    cleanupPolicy: "Permanent operational kill switch; never auto-removed.",
    defaultValue: false,
    scope: "public",
    environments: { local: false, staging: false, production: false },
  },
  {
    key: "signup_mode_open",
    description: "Controls whether new self-serve signups are open or routed to waitlist.",
    owner: "growth-platform",
    createdAt: "2026-12-01",
    sunsetDate: "permanent-ops-killswitch",
    cleanupPolicy: "Permanent operational kill switch managed via Admin Ops.",
    defaultValue: true,
    scope: "public",
    environments: { local: true, staging: true, production: true },
  },
  {
    key: "cloud_two_factor_ui",
    description: "Enables TOTP Two-Factor Authentication enrollment card on /app/security.",
    owner: "appsec-team",
    createdAt: "2026-12-26",
    sunsetDate: "2027-06-30",
    cleanupPolicy: "Remove flag after Neon Auth 2FA plugin is enabled across all production branches.",
    defaultValue: true,
    scope: "tenant",
    environments: { local: true, staging: true, production: true },
  },
  {
    key: "cloud_toast_undo",
    description: "Enables centralized accessible Toast stack with 8s Undo for reversible settings.",
    owner: "uiux-team",
    createdAt: "2026-12-26",
    sunsetDate: "2027-03-31",
    cleanupPolicy: "Remove flag once undoable actions are verified across 2 stable releases.",
    defaultValue: true,
    scope: "tenant",
    environments: { local: true, staging: true, production: true },
  },
] as const;

export function detectOrbitEnv(env: Partial<CloudEnv>): OrbitEnvName {
  const raw = (env.APP_ENV || "").toLowerCase().trim();
  if (raw === "local" || raw === "test") return "local";
  if (raw === "staging") return "staging";
  if (raw === "production" || raw === "prod") return "production";
  if (env.ORBIT_API_BASE_URL && !env.ORBIT_API_BASE_URL.includes("127.0.0.1")) {
    return "production";
  }
  return "local";
}

export async function resolveFeatureFlags(
  env: Partial<CloudEnv>,
  scope?: "public" | "tenant",
): Promise<Record<string, boolean>> {
  const targetEnv = detectOrbitEnv(env);
  const out: Record<string, boolean> = {};
  const kv = env.FEATURE_FLAGS_KV ?? env.SITE_CONFIG_KV;

  for (const flag of FEATURE_FLAG_REGISTRY) {
    if (scope && flag.scope !== scope) continue;
    let val = flag.environments[targetEnv] ?? flag.defaultValue;
    if (kv) {
      try {
        const raw = await kv.get(`flag:${targetEnv}:${flag.key}`);
        if (raw === "true" || raw === "1") val = true;
        else if (raw === "false" || raw === "0") val = false;
      } catch {
        // Fallback to static registry default
      }
    }
    out[flag.key] = val;
  }
  return out;
}

export function validateFeatureFlagRegistry(now: Date = new Date()): string[] {
  const errors: string[] = [];
  const seen = new Set<string>();
  const todayIso = now.toISOString().slice(0, 10);

  for (const flag of FEATURE_FLAG_REGISTRY) {
    if (!flag.key || !/^[a-z0-9_]+$/.test(flag.key)) {
      errors.push(`Invalid flag key: "${flag.key}"`);
    }
    if (seen.has(flag.key)) {
      errors.push(`Duplicate flag key: "${flag.key}"`);
    }
    seen.add(flag.key);
    if (!flag.owner?.trim()) {
      errors.push(`Flag "${flag.key}" is missing owner`);
    }
    if (!flag.cleanupPolicy?.trim()) {
      errors.push(`Flag "${flag.key}" is missing cleanupPolicy`);
    }
    if (!flag.sunsetDate?.trim()) {
      errors.push(`Flag "${flag.key}" is missing sunsetDate`);
    } else if (flag.sunsetDate !== "permanent-ops-killswitch") {
      if (!/^\d{4}-\d{2}-\d{2}$/.test(flag.sunsetDate)) {
        errors.push(`Flag "${flag.key}" has invalid sunsetDate "${flag.sunsetDate}"`);
      } else if (flag.sunsetDate < todayIso) {
        errors.push(`Flag "${flag.key}" passed sunsetDate ${flag.sunsetDate} (today ${todayIso})`);
      }
    }
  }
  return errors;
}
