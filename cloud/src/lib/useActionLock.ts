import { useCallback, useRef, useState } from "react";

export interface ActionLockRunContext {
  idempotencyKey: string;
}

export interface ActionLock {
  isLocked: (actionKey: string) => boolean;
  getInFlightKeys: () => string[];
  run: <T>(
    actionKey: string,
    fn: (ctx: ActionLockRunContext) => Promise<T>,
  ) => Promise<T | undefined>;
}

let fallbackCounter = 0;

function generateIdempotencyKey(actionKey: string): string {
  const sanitized = actionKey.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 32) || "action";
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `orb_${sanitized}_${crypto.randomUUID()}`;
  }
  fallbackCounter += 1;
  return `orb_${sanitized}_${Date.now().toString(36)}_${fallbackCounter.toString(36)}`;
}

/**
 * Pure helper that tracks per-action in-flight locks and generates a unique
 * Idempotency-Key per user-initiated action. Rapid duplicate calls while an
 * actionKey is in flight return undefined immediately without invoking fn.
 */
export function createActionLock(
  onChange?: (inFlight: ReadonlySet<string>) => void,
): ActionLock {
  const inFlight = new Set<string>();

  return {
    isLocked(actionKey: string): boolean {
      return inFlight.has(actionKey);
    },

    getInFlightKeys(): string[] {
      return Array.from(inFlight);
    },

    async run<T>(
      actionKey: string,
      fn: (ctx: ActionLockRunContext) => Promise<T>,
    ): Promise<T | undefined> {
      if (inFlight.has(actionKey)) {
        return undefined;
      }

      inFlight.add(actionKey);
      onChange?.(new Set(inFlight));

      try {
        const idempotencyKey = generateIdempotencyKey(actionKey);
        return await fn({ idempotencyKey });
      } finally {
        inFlight.delete(actionKey);
        onChange?.(new Set(inFlight));
      }
    },
  };
}

export interface UseActionLockResult {
  inFlight: ReadonlySet<string>;
  isLocked: (actionKey: string) => boolean;
  runWithLock: <T>(
    actionKey: string,
    fn: (ctx: ActionLockRunContext) => Promise<T>,
  ) => Promise<T | undefined>;
}

/**
 * React hook wrapping createActionLock with synchronous ref-backed duplicate
 * click prevention and reactive inFlight state for disabled button rendering.
 */
export function useActionLock(): UseActionLockResult {
  const [inFlight, setInFlight] = useState<ReadonlySet<string>>(() => new Set());
  const lockRef = useRef<ActionLock | null>(null);

  if (!lockRef.current) {
    lockRef.current = createActionLock((next) => {
      setInFlight(next);
    });
  }

  const isLocked = useCallback(
    (actionKey: string) => lockRef.current?.isLocked(actionKey) ?? inFlight.has(actionKey),
    [inFlight],
  );

  const runWithLock = useCallback(
    <T>(actionKey: string, fn: (ctx: ActionLockRunContext) => Promise<T>) => {
      return lockRef.current!.run(actionKey, fn);
    },
    [],
  );

  return { inFlight, isLocked, runWithLock };
}
