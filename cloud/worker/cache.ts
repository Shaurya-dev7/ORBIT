import type { CloudEnv } from "./types";

export const CACHE_TTL_SECS = {
  profile: 60,
  guardrails: 60,
  siteConfig: 30,
  jwks: 300,
} as const;

interface L1Entry {
  value: string;
  expiresAtMs: number;
}

const MAX_L1_ENTRIES = 500;
const l1Cache = new Map<string, L1Entry>();

export function clearMetadataCacheForTest(): void {
  l1Cache.clear();
}

function setL1(key: string, value: string, ttlSecs: number, nowMs = Date.now()): void {
  if (l1Cache.size >= MAX_L1_ENTRIES) {
    const oldest = l1Cache.keys().next().value;
    if (oldest) l1Cache.delete(oldest);
  }
  l1Cache.set(key, { value, expiresAtMs: nowMs + ttlSecs * 1000 });
}

function getL1(key: string, nowMs = Date.now()): string | null {
  const hit = l1Cache.get(key);
  if (!hit) return null;
  if (nowMs >= hit.expiresAtMs) {
    l1Cache.delete(key);
    return null;
  }
  return hit.value;
}

export async function readThroughMetadataCache<T>(
  env: Partial<CloudEnv>,
  key: string,
  ttlSecs: number,
  loader: () => Promise<T>,
  nowMs = Date.now(),
): Promise<{ value: T; cacheHit: boolean }> {
  const l1 = getL1(key, nowMs);
  if (l1 !== null) {
    try {
      return { value: JSON.parse(l1) as T, cacheHit: true };
    } catch {
      l1Cache.delete(key);
    }
  }

  const kv = env.SITE_CONFIG_KV;
  if (kv) {
    try {
      const kvRaw = await kv.get(key);
      if (kvRaw !== null) {
        setL1(key, kvRaw, ttlSecs, nowMs);
        return { value: JSON.parse(kvRaw) as T, cacheHit: true };
      }
    } catch {
      // Fall back cleanly to loader
    }
  }

  const fresh = await loader();
  const serialized = JSON.stringify(fresh);
  setL1(key, serialized, ttlSecs, nowMs);

  if (kv) {
    try {
      await kv.put(key, serialized, { expirationTtl: Math.max(60, ttlSecs) });
    } catch {
      // Best-effort KV write
    }
  }

  return { value: fresh, cacheHit: false };
}

export async function invalidateMetadataKeys(
  env: Partial<CloudEnv>,
  keys: string[],
): Promise<void> {
  for (const key of keys) {
    l1Cache.delete(key);
  }
  const kv = env.SITE_CONFIG_KV;
  if (kv && typeof kv.delete === "function") {
    await Promise.allSettled(keys.map((key) => kv.delete(key)));
  }
}

export function tenantCacheKeys(tenantId: string): string[] {
  return [
    `meta:profile:${tenantId}`,
    `meta:guardrails:${tenantId}`,
  ];
}
