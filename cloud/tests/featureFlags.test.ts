import { describe, expect, it } from "vitest";
import {
  FEATURE_FLAG_REGISTRY,
  resolveFeatureFlags,
  validateFeatureFlagRegistry,
} from "../worker/flags";

describe("Feature Flag Governance & KV Resolution", () => {
  it("enforces owner, cleanupPolicy, and non-expired sunsetDate on every registered flag", () => {
    const errors = validateFeatureFlagRegistry(new Date("2026-12-26T00:00:00Z"));
    expect(errors).toEqual([]);
    expect(FEATURE_FLAG_REGISTRY.length).toBeGreaterThanOrEqual(4);
  });

  it("resolves environment defaults and KV overrides without redeploying", async () => {
    const kvStore = new Map<string, string>([
      ["flag:staging:maintenance_mode", "true"],
    ]);
    const flags = await resolveFeatureFlags({
      APP_ENV: "staging",
      ORBIT_API_BASE_URL: "https://staging-kernel.orbit-ai.dev",
      FEATURE_FLAGS_KV: {
        get: async (k) => kvStore.get(k) ?? null,
        put: async (k, v) => {
          kvStore.set(k, v);
        },
      },
    });
    expect(flags.maintenance_mode).toBe(true);
    expect(flags.cloud_two_factor_ui).toBe(true);
  });
});
