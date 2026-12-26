import { beforeEach, describe, expect, it } from "vitest";
import {
  CACHE_TTL_SECS,
  clearMetadataCacheForTest,
  invalidateMetadataKeys,
  readThroughMetadataCache,
  tenantCacheKeys,
} from "../worker/cache";

describe("MetadataCache (read-through + TTL + write invalidation)", () => {
  beforeEach(() => {
    clearMetadataCacheForTest();
  });

  it("serves cache hits within TTL and expires after TTL", async () => {
    let loads = 0;
    const loader = async () => {
      loads += 1;
      return { preset: "dpdp", loads };
    };

    const first = await readThroughMetadataCache({}, "meta:guardrails:t1", CACHE_TTL_SECS.guardrails, loader, 1_000);
    expect(first.cacheHit).toBe(false);
    expect(first.value.loads).toBe(1);

    const second = await readThroughMetadataCache({}, "meta:guardrails:t1", CACHE_TTL_SECS.guardrails, loader, 30_000);
    expect(second.cacheHit).toBe(true);
    expect(second.value.loads).toBe(1);

    // Past 60s TTL -> re-loads fresh value
    const expired = await readThroughMetadataCache({}, "meta:guardrails:t1", CACHE_TTL_SECS.guardrails, loader, 62_000);
    expect(expired.cacheHit).toBe(false);
    expect(expired.value.loads).toBe(2);
  });

  it("immediately invalidates tenant metadata keys on write mutation", async () => {
    let version = 1;
    await readThroughMetadataCache(
      {},
      "meta:profile:t_write",
      CACHE_TTL_SECS.profile,
      async () => ({ version }),
      1_000,
    );

    version = 2;
    await invalidateMetadataKeys({}, tenantCacheKeys("t_write"));

    const afterWrite = await readThroughMetadataCache(
      {},
      "meta:profile:t_write",
      CACHE_TTL_SECS.profile,
      async () => ({ version }),
      2_000,
    );
    expect(afterWrite.cacheHit).toBe(false);
    expect(afterWrite.value.version).toBe(2);
  });

  it("deletes keys from SITE_CONFIG_KV on invalidation so cleared L1 isolates never read stale KV", async () => {
    const kvMap = new Map<string, string>();
    const env = {
      SITE_CONFIG_KV: {
        get: async (k: string) => kvMap.get(k) ?? null,
        put: async (k: string, v: string) => {
          kvMap.set(k, v);
        },
        delete: async (k: string) => {
          kvMap.delete(k);
        },
      },
    };

    let version = 1;
    await readThroughMetadataCache(
      env,
      "meta:profile:t_kv",
      CACHE_TTL_SECS.profile,
      async () => ({ version }),
      1_000,
    );
    expect(kvMap.has("meta:profile:t_kv")).toBe(true);

    version = 2;
    await invalidateMetadataKeys(env, tenantCacheKeys("t_kv"));
    clearMetadataCacheForTest();
    expect(kvMap.has("meta:profile:t_kv")).toBe(false);

    const afterWrite = await readThroughMetadataCache(
      env,
      "meta:profile:t_kv",
      CACHE_TTL_SECS.profile,
      async () => ({ version }),
      2_000,
    );
    expect(afterWrite.cacheHit).toBe(false);
    expect(afterWrite.value.version).toBe(2);
  });
});
