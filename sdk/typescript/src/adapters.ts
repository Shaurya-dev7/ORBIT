import type { OrbitClient } from "./client.js";
import { OrbitError } from "./errors.js";
import type { ConflictPolicy, StateScope } from "./types.js";

export interface OrbitVercelProviderConfig {
  name: "orbit";
  baseURL: string;
  apiKey: string;
  headers: Record<string, string>;
  includeUsage: true;
}

/**
 * Returns a configuration object shaped for `@ai-sdk/openai-compatible`'s `createOpenAICompatible(...)`,
 * routing all chat completions through ORBIT `/v1/chat/completions` with task fencing headers.
 */
export function createOrbitVercelProviderConfig(params: {
  baseUrl?: string;
  taskId: string;
  attemptEpoch: number;
  taskToken?: string | null;
}): OrbitVercelProviderConfig {
  const root = (params.baseUrl ?? "http://127.0.0.1:8080").replace(/\/+$/, "");
  const baseURL = root.endsWith("/v1") ? root : `${root}/v1`;
  return {
    name: "orbit",
    baseURL,
    apiKey: params.taskToken && params.taskToken.trim().length > 0 ? params.taskToken : "orbit-managed",
    headers: {
      "x-orbit-task-id": params.taskId,
      "x-orbit-attempt-epoch": String(params.attemptEpoch),
    },
    includeUsage: true,
  };
}

export interface LangGraphRunnableConfig {
  configurable?: {
    thread_id?: string;
    checkpoint_ns?: string;
    checkpoint_id?: string;
    [key: string]: unknown;
  };
}

export interface LangGraphCheckpointTuple {
  config: LangGraphRunnableConfig;
  checkpoint: Record<string, unknown>;
  metadata: Record<string, unknown>;
  parentConfig?: LangGraphRunnableConfig;
  pendingWrites?: Array<[string, string, unknown]>;
}

/**
 * Zero-dependency duck-typed LangGraph.js `BaseCheckpointSaver` backed 100% by
 * ORBIT's versioned CAS Shared Blackboard (`scope = "workflow"`, `namespace = "langgraph:<thread_id>"`).
 */
export class OrbitLangGraphCheckpointer {
  private readonly client: OrbitClient;
  private readonly workflowId: string;
  private readonly scope: StateScope;
  private readonly conflictPolicy: ConflictPolicy;
  private readonly headers?: Record<string, string>;

  constructor(params: {
    client: OrbitClient;
    workflowId: string;
    scope?: StateScope;
    conflictPolicy?: ConflictPolicy;
    headers?: Record<string, string>;
  }) {
    this.client = params.client;
    this.workflowId = params.workflowId;
    this.scope = params.scope ?? "workflow";
    this.conflictPolicy = params.conflictPolicy ?? "reject_stale";
    this.headers = params.headers;
  }

  private threadId(config: LangGraphRunnableConfig): string {
    return config.configurable?.thread_id ?? "default";
  }

  private checkpointKey(threadId: string, checkpointId: string): string {
    return `langgraph:${threadId}:cp:${checkpointId}`;
  }

  private latestKey(threadId: string): string {
    return `langgraph:${threadId}:latest`;
  }

  private writesKey(threadId: string, checkpointId: string): string {
    return `langgraph:${threadId}:writes:${checkpointId}`;
  }

  private async readVersion(key: string): Promise<number> {
    try {
      const entry = await this.client.readState(
        this.scope,
        this.workflowId,
        key,
        this.headers,
      );
      return entry.version;
    } catch (err) {
      if (err instanceof OrbitError && err.code === "STATE_NOT_FOUND") {
        return 0;
      }
      throw err;
    }
  }

  async put(
    config: LangGraphRunnableConfig,
    checkpoint: Record<string, unknown>,
    metadata: Record<string, unknown> = {},
  ): Promise<LangGraphRunnableConfig> {
    const tid = this.threadId(config);
    const cpId =
      typeof checkpoint.id === "string" && checkpoint.id.length > 0
        ? checkpoint.id
        : crypto.randomUUID();
    const parentId = config.configurable?.checkpoint_id;
    const payload = {
      checkpoint,
      metadata,
      parent_checkpoint_id: parentId ?? null,
    };

    const cpKey = this.checkpointKey(tid, cpId);
    const cpVer = await this.readVersion(cpKey);
    await this.client.writeState(
      this.scope,
      this.workflowId,
      cpKey,
      {
        value: payload,
        expected_version: cpVer,
        conflict_policy: this.conflictPolicy,
        summary: `LangGraph checkpoint ${cpId} for thread ${tid}`,
        tags: ["langgraph", `thread:${tid}`],
      },
      this.headers,
    );

    const latKey = this.latestKey(tid);
    const latVer = await this.readVersion(latKey);
    await this.client.writeState(
      this.scope,
      this.workflowId,
      latKey,
      {
        value: { checkpoint_id: cpId },
        expected_version: latVer,
        conflict_policy: this.conflictPolicy,
        summary: `Latest LangGraph checkpoint pointer for thread ${tid}`,
        tags: ["langgraph", `thread:${tid}`, "latest"],
      },
      this.headers,
    );

    return {
      configurable: {
        ...config.configurable,
        thread_id: tid,
        checkpoint_id: cpId,
      },
    };
  }

  async putWrites(
    config: LangGraphRunnableConfig,
    writes: Array<[string, unknown]>,
    taskId: string,
  ): Promise<void> {
    const tid = this.threadId(config);
    const cpId = config.configurable?.checkpoint_id ?? "latest";
    const key = this.writesKey(tid, cpId);
    let existing: Array<[string, string, unknown]> = [];
    let ver = 0;
    try {
      const entry = await this.client.readState(
        this.scope,
        this.workflowId,
        key,
        this.headers,
      );
      ver = entry.version;
      if (Array.isArray(entry.value)) {
        existing = entry.value as Array<[string, string, unknown]>;
      }
    } catch (err) {
      if (err instanceof OrbitError && err.code === "STATE_NOT_FOUND") {
        ver = 0;
      } else {
        throw err;
      }
    }
    for (const [channel, value] of writes) {
      existing.push([taskId, channel, value]);
    }
    await this.client.writeState(
      this.scope,
      this.workflowId,
      key,
      {
        value: existing,
        expected_version: ver,
        conflict_policy: this.conflictPolicy,
        summary: `LangGraph pending writes for ${tid}:${cpId}`,
        tags: ["langgraph", `thread:${tid}`, "writes"],
      },
      this.headers,
    );
  }

  async getTuple(
    config: LangGraphRunnableConfig,
  ): Promise<LangGraphCheckpointTuple | undefined> {
    const tid = this.threadId(config);
    let cpId = config.configurable?.checkpoint_id;
    if (!cpId) {
      try {
        const lat = await this.client.readState(
          this.scope,
          this.workflowId,
          this.latestKey(tid),
          this.headers,
        );
        const val = lat.value as { checkpoint_id?: string } | null;
        cpId = val?.checkpoint_id;
      } catch (err) {
        if (err instanceof OrbitError && err.code === "STATE_NOT_FOUND") {
          return undefined;
        }
        throw err;
      }
    }
    if (!cpId) return undefined;

    try {
      const entry = await this.client.readState(
        this.scope,
        this.workflowId,
        this.checkpointKey(tid, cpId),
        this.headers,
      );
      const stored = entry.value as {
        checkpoint: Record<string, unknown>;
        metadata?: Record<string, unknown>;
        parent_checkpoint_id?: string | null;
      };
      let pendingWrites: Array<[string, string, unknown]> = [];
      try {
        const wEntry = await this.client.readState(
          this.scope,
          this.workflowId,
          this.writesKey(tid, cpId),
          this.headers,
        );
        if (Array.isArray(wEntry.value)) {
          pendingWrites = wEntry.value as Array<[string, string, unknown]>;
        }
      } catch (err) {
        if (err instanceof OrbitError && err.code === "STATE_NOT_FOUND") {
          pendingWrites = [];
        } else {
          throw err;
        }
      }
      return {
        config: {
          configurable: {
            ...config.configurable,
            thread_id: tid,
            checkpoint_id: cpId,
          },
        },
        checkpoint: stored.checkpoint,
        metadata: stored.metadata ?? {},
        parentConfig: stored.parent_checkpoint_id
          ? {
              configurable: {
                thread_id: tid,
                checkpoint_id: stored.parent_checkpoint_id,
              },
            }
          : undefined,
        pendingWrites,
      };
    } catch (err) {
      if (err instanceof OrbitError && err.code === "STATE_NOT_FOUND") {
        return undefined;
      }
      throw err;
    }
  }

  async get(
    config: LangGraphRunnableConfig,
  ): Promise<Record<string, unknown> | undefined> {
    const tuple = await this.getTuple(config);
    return tuple?.checkpoint;
  }

  async *list(
    config: LangGraphRunnableConfig,
    options?: { limit?: number },
  ): AsyncGenerator<LangGraphCheckpointTuple> {
    const tid = this.threadId(config);
    const prefix = `langgraph:${tid}:cp:`;
    const entries = await this.client.listState({
      scope: this.scope,
      scopeId: this.workflowId,
    });
    let count = 0;
    for (const summary of entries) {
      if (!summary.key.startsWith(prefix)) continue;
      const cpId = summary.key.slice(prefix.length);
      const tuple = await this.getTuple({
        configurable: { thread_id: tid, checkpoint_id: cpId },
      });
      if (tuple) {
        yield tuple;
        count += 1;
        if (options?.limit && count >= options.limit) {
          return;
        }
      }
    }
  }
}
