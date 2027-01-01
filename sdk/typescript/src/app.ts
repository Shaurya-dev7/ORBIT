import { AsyncLocalStorage } from "node:async_hooks";

export interface DurableStepStore {
  getStep(taskId: string, stepKey: string): Promise<{ found: boolean; value?: unknown }>;
  putStep(taskId: string, stepKey: string, value: unknown): Promise<void>;
}

export interface OrbitExecutionContext {
  taskId: string;
  attemptEpoch: number;
  store: DurableStepStore;
}

export interface OrbitAppOptions {
  baseUrl?: string;
  apiKey?: string;
  store?: DurableStepStore;
}

export interface OrbitAgentOptions {
  name: string;
  dailyBudgetUsd?: number;
  taskId?: string;
  attemptEpoch?: number;
}

export interface OrbitEffectOptions<T> {
  reconcile?: (effectKey: string, ctx: OrbitExecutionContext) => Promise<T>;
}

const executionStorage = new AsyncLocalStorage<OrbitExecutionContext>();

/** In-memory durable step store for local tests and zero-setup prototyping. */
export class MemoryStepStore implements DurableStepStore {
  private readonly data = new Map<string, unknown>();

  async getStep(taskId: string, stepKey: string): Promise<{ found: boolean; value?: unknown }> {
    const k = `${taskId}::${stepKey}`;
    if (this.data.has(k)) {
      return { found: true, value: this.data.get(k) };
    }
    return { found: false };
  }

  async putStep(taskId: string, stepKey: string, value: unknown): Promise<void> {
    this.data.set(`${taskId}::${stepKey}`, value);
  }
}

/**
 * Ergonomic zero-rewrite durable agent & step wrapper (`P3.1` TypeScript parity).
 * Uses Node's built-in `AsyncLocalStorage` (zero runtime npm dependencies).
 */
export class OrbitApp {
  public readonly baseUrl?: string;
  public readonly apiKey?: string;
  public readonly store: DurableStepStore;

  constructor(opts: OrbitAppOptions = {}) {
    this.baseUrl = opts.baseUrl;
    this.apiKey = opts.apiKey;
    this.store = opts.store ?? new MemoryStepStore();
  }

  currentContext(): OrbitExecutionContext | undefined {
    return executionStorage.getStore();
  }

  /**
   * Wraps a function as a durable checkpointed step. On crash resume with the same `taskId`,
   * cached outputs are returned immediately with zero duplicate execution.
   */
  step<TArgs extends unknown[], TResult>(
    stepKey: string,
    fn: (...args: TArgs) => Promise<TResult> | TResult,
  ): (...args: TArgs) => Promise<TResult> {
    return async (...args: TArgs): Promise<TResult> => {
      const ctx = executionStorage.getStore();
      if (!ctx) {
        return await fn(...args);
      }
      const cached = await ctx.store.getStep(ctx.taskId, stepKey);
      if (cached.found) {
        return cached.value as TResult;
      }
      const result = await fn(...args);
      await ctx.store.putStep(ctx.taskId, stepKey, result);
      return result;
    };
  }

  /**
   * Runs a side-effecting operation guarded by an idempotent effect key and optional
   * `reconcile` hook (`INV-05`: never blindly retry unknown outcomes).
   */
  async effect<T>(
    effectKey: string,
    fn: () => Promise<T> | T,
    opts?: OrbitEffectOptions<T>,
  ): Promise<T> {
    const ctx = executionStorage.getStore();
    if (!ctx) {
      return await fn();
    }
    const doneKey = `effect:${effectKey}`;
    const inflightKey = `effect_inflight:${effectKey}`;
    const cached = await ctx.store.getStep(ctx.taskId, doneKey);
    if (cached.found) {
      return cached.value as T;
    }
    const inflight = await ctx.store.getStep(ctx.taskId, inflightKey);
    if (inflight.found && opts?.reconcile) {
      const reconciled = await opts.reconcile(effectKey, ctx);
      await ctx.store.putStep(ctx.taskId, doneKey, reconciled);
      return reconciled;
    }
    await ctx.store.putStep(ctx.taskId, inflightKey, true);
    const result = await fn();
    await ctx.store.putStep(ctx.taskId, doneKey, result);
    return result;
  }

  /**
   * Wraps an agent entrypoint in a durable execution context bound to `(taskId, attemptEpoch)`.
   */
  agent<TArgs extends unknown[], TResult>(
    opts: OrbitAgentOptions,
    fn: (...args: TArgs) => Promise<TResult> | TResult,
  ): ((...args: TArgs) => Promise<TResult>) & {
    runWithTask: (
      taskId: string,
      attemptEpoch: number,
      ...args: TArgs
    ) => Promise<TResult>;
  } {
    const runWithTask = async (
      taskId: string,
      attemptEpoch: number,
      ...args: TArgs
    ): Promise<TResult> => {
      const ctx: OrbitExecutionContext = {
        taskId,
        attemptEpoch,
        store: this.store,
      };
      return executionStorage.run(ctx, () => Promise.resolve(fn(...args)));
    };
    const wrapped = (async (...args: TArgs): Promise<TResult> => {
      const taskId = opts.taskId ?? `agent:${opts.name}`;
      const epoch = opts.attemptEpoch ?? 1;
      return runWithTask(taskId, epoch, ...args);
    }) as ((...args: TArgs) => Promise<TResult>) & {
      runWithTask: (
        taskId: string,
        attemptEpoch: number,
        ...args: TArgs
      ) => Promise<TResult>;
    };
    wrapped.runWithTask = runWithTask;
    return wrapped;
  }
}
