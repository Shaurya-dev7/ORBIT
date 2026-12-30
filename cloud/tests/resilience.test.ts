import { afterEach, describe, expect, it, vi } from "vitest";
import {
  CircuitBreaker,
  clearSwrSnapshot,
  isTransientFailure,
  readSwrSnapshot,
  retryWithBackoff,
  writeSwrSnapshot,
} from "../src/lib/resilience";
import { createActionLock } from "../src/lib/useActionLock";

describe("resilience.ts & useActionLock.ts", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    if (typeof window !== "undefined" && window.sessionStorage) {
      window.sessionStorage.clear();
    }
  });

  it("retries transient 503 failures and recovers without surfacing error", async () => {
    let attempts = 0;
    const result = await retryWithBackoff(
      async () => {
        attempts += 1;
        if (attempts < 3) {
          const err = new Error("Service Unavailable") as Error & { status?: number; code?: string };
          err.status = 503;
          err.code = "LOCAL_BFF_STARTING";
          throw err;
        }
        return { ok: true, attempts };
      },
      { maxRetries: 4, baseDelaysMs: [5, 5, 5, 5] },
    );

    expect(result).toEqual({ ok: true, attempts: 3 });
    expect(attempts).toBe(3);
  });

  it("does not retry non-transient 400/401 errors or caller-aborted requests", async () => {
    let badReqAttempts = 0;
    await expect(
      retryWithBackoff(
        async () => {
          badReqAttempts += 1;
          const err = new Error("Bad Request") as Error & { status?: number };
          err.status = 400;
          throw err;
        },
        { maxRetries: 4, baseDelaysMs: [5, 5] },
      ),
    ).rejects.toThrow("Bad Request");
    expect(badReqAttempts).toBe(1);

    const ac = new AbortController();
    ac.abort();
    expect(isTransientFailure(503, "LOCAL_BFF_STARTING", new Error("503"), ac.signal)).toBe(false);
    await expect(
      retryWithBackoff(async () => "never", { signal: ac.signal }),
    ).rejects.toThrow(/aborted/i);
  });

  it("fails fast on per-attempt request timeout instead of amplifying into 5x retries", async () => {
    let attempts = 0;
    await expect(
      retryWithBackoff(
        async ({ signal }) => {
          attempts += 1;
          return new Promise((_, reject) => {
            signal.addEventListener("abort", () => {
              const err = new Error("Request timed out");
              err.name = "AbortError";
              reject(err);
            });
          });
        },
        { timeoutMs: 100, maxRetries: 4, baseDelaysMs: [5, 5, 5, 5] },
      ),
    ).rejects.toThrow(/timed out/i);
    expect(attempts).toBe(1);
  });

  it("transitions CircuitBreaker closed -> open -> half-open -> closed and supports reset", () => {
    let fakeNow = 1_000;
    const cb = new CircuitBreaker({ failureThreshold: 3, cooldownMs: 8_000, now: () => fakeNow });

    expect(cb.getState()).toBe("closed");
    expect(cb.canAttempt()).toBe(true);

    cb.recordFailure();
    cb.recordFailure();
    expect(cb.getState()).toBe("closed");

    cb.recordFailure();
    expect(cb.getState()).toBe("open");
    expect(cb.canAttempt()).toBe(false);

    // Advance past cooldown -> half-open allows exactly 1 probe
    fakeNow += 8_000;
    expect(cb.getState()).toBe("half-open");
    expect(cb.canAttempt()).toBe(true);
    expect(cb.canAttempt()).toBe(false);

    cb.recordSuccess();
    expect(cb.getState()).toBe("closed");
    expect(cb.canAttempt()).toBe(true);

    // Force open and verify manual reset()
    cb.recordFailure();
    cb.recordFailure();
    cb.recordFailure();
    expect(cb.getState()).toBe("open");
    cb.reset();
    expect(cb.getState()).toBe("closed");
    expect(cb.canAttempt()).toBe(true);
  });

  it("sanitizes SWR snapshots so zero JWTs, orb_ keys, or BYOK secrets are ever stored", () => {
    const store = new Map<string, string>();
    const fakeStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
      clear: () => {
        store.clear();
      },
      key: (i: number) => Array.from(store.keys())[i] ?? null,
      get length() {
        return store.size;
      },
    } as Storage;

    vi.stubGlobal("window", { sessionStorage: fakeStorage });

    const dirtyInput = {
      onboarding_completed: true,
      tenant_id: "u_cef64d2fe2f4",
      email: "shaurya@example.com",
      display_name: "Shaurya",
      workspace_name: "ORBIT Core",
      account_type: "individual",
      last_route: "/console",
      workspaces: [{ tenant_id: "u_cef64d2fe2f4", name: "ORBIT Core", role: "owner" }],
      // Attempted secret leaks that MUST be stripped:
      jwtToken: "eyJhbGciOiJFZERTQSJ9.secret.sig",
      apiKey: "orb_live_should_never_be_stored",
      byokKey: "sk-proj-should_never_be_stored",
    } as unknown as Parameters<typeof writeSwrSnapshot>[1];

    writeSwrSnapshot("user_sub_1", dirtyInput);

    const rawSerialized = store.get("orbit.swr.v1:user_sub_1") ?? "";
    expect(rawSerialized).not.toContain("eyJhbGciOiJFZERTQSJ9");
    expect(rawSerialized).not.toContain("orb_live_should_never_be_stored");
    expect(rawSerialized).not.toContain("sk-proj-should_never_be_stored");

    const parsed = readSwrSnapshot("user_sub_1");
    expect(parsed?.tenant_id).toBe("u_cef64d2fe2f4");
    expect(parsed?.workspace_name).toBe("ORBIT Core");
    expect(parsed?.last_route).toBe("/console");

    clearSwrSnapshot("user_sub_1");
    expect(readSwrSnapshot("user_sub_1")).toBeNull();
  });

  it("deduplicates 10x rapid clicks via createActionLock and generates unique Idempotency-Keys", async () => {
    const lock = createActionLock();
    let executedCount = 0;
    const seenKeys: string[] = [];

    let releaseFirst!: () => void;
    const gate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });

    const attempts = Array.from({ length: 10 }, () =>
      lock.run("save-provider-key", async ({ idempotencyKey }) => {
        executedCount += 1;
        seenKeys.push(idempotencyKey);
        await gate;
        return "saved";
      }),
    );

    expect(lock.isLocked("save-provider-key")).toBe(true);
    expect(executedCount).toBe(1);

    // Different actionKey runs independently without blocking
    const otherResult = await lock.run("create-project", async ({ idempotencyKey }) => {
      seenKeys.push(idempotencyKey);
      return "project-created";
    });
    expect(otherResult).toBe("project-created");

    releaseFirst();
    const results = await Promise.all(attempts);
    expect(results.filter((r) => r === "saved")).toHaveLength(1);
    expect(results.filter((r) => r === undefined)).toHaveLength(9);
    expect(lock.isLocked("save-provider-key")).toBe(false);

    // Second invocation after unlock gets a brand new Idempotency-Key
    await lock.run("save-provider-key", async ({ idempotencyKey }) => {
      seenKeys.push(idempotencyKey);
      return "saved-again";
    });

    expect(seenKeys).toHaveLength(3);
    expect(new Set(seenKeys).size).toBe(3);
  });

  it("prevents stale out-of-order async responses via AbortController + monotonic sequence", async () => {
    let seq = 0;
    let activeAbort: AbortController | null = null;
    let committedValue = "";

    const loadData = async (value: string, delayMs: number) => {
      activeAbort?.abort();
      const ac = new AbortController();
      activeAbort = ac;
      const mySeq = ++seq;

      await new Promise((resolve) => setTimeout(resolve, delayMs));
      if (ac.signal.aborted || mySeq !== seq) {
        return;
      }
      committedValue = value;
    };

    const slowFirst = loadData("stale-workspace-A", 40);
    const fastSecond = loadData("fresh-workspace-B", 5);
    await Promise.all([slowFirst, fastSecond]);

    expect(committedValue).toBe("fresh-workspace-B");
  });
});
