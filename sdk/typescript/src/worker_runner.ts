import { createHash } from "node:crypto";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { OrbitIpcConnection, makeEnvelope } from "./ipc.js";
import { OrbitClient } from "./client.js";
import { OrbitError, errorFromApi, isApiErrorResponse } from "./errors.js";
import type {
  ChatCompletionChunk,
  ChatCompletionRequest,
  CheckpointDto,
  ConflictPolicy,
  ExecutionMode,
  IpcEnvelope,
  QuarantinedExtractPolicy,
  QuarantinedExtractResponse,
  SearchStateResponse,
  StateEntryResponse,
  StateScope,
  ToolBatchResponse,
  ToolSearchResponse,
} from "./types.js";

export class TaskContext {
  public readonly taskId: string;
  public readonly attemptEpoch: number;
  public readonly input: unknown;
  public readonly executionMode: ExecutionMode;
  public readonly forkAfterStep: string | null;
  public readonly traceparent: string | null;
  public readonly dependencyOutputs: unknown;
  public readonly barrierResults: unknown;
  public readonly gatewayUrl: string;
  private readonly ipc: OrbitIpcConnection;
  private readonly taskToken: string | null;
  private readonly priorCheckpoints: Map<string, CheckpointDto>;
  private readonly abortController = new AbortController();

  constructor(params: {
    taskId: string;
    attemptEpoch: number;
    input: unknown;
    checkpoints: CheckpointDto[];
    executionMode: ExecutionMode;
    forkAfterStep: string | null;
    traceparent: string | null;
    dependencyOutputs: unknown;
    barrierResults: unknown;
    ipc: OrbitIpcConnection;
    gatewayUrl: string;
    taskToken?: string | null;
  }) {
    this.taskId = params.taskId;
    this.attemptEpoch = params.attemptEpoch;
    this.input = params.input;
    this.executionMode = params.executionMode;
    this.forkAfterStep = params.forkAfterStep;
    this.traceparent = params.traceparent;
    this.dependencyOutputs = params.dependencyOutputs;
    this.barrierResults = params.barrierResults;
    this.ipc = params.ipc;
    this.gatewayUrl = params.gatewayUrl.replace(/\/+$/, "");
    const rawTok =
      params.taskToken ??
      process.env.ORBIT_TASK_TOKEN ??
      process.env.ORBIT_WORKER_TOKEN ??
      process.env.ORBIT_API_KEY ??
      null;
    this.taskToken = rawTok && rawTok.trim().length > 0 ? rawTok.trim() : null;
    this.priorCheckpoints = new Map(
      params.checkpoints.map((cp) => [cp.step_key, cp]),
    );
  }

  private authHeaders(): Record<string, string> {
    return this.taskToken ? { Authorization: `Bearer ${this.taskToken}` } : {};
  }

  get signal(): AbortSignal {
    return this.abortController.signal;
  }

  cancel(): void {
    this.abortController.abort();
  }

  hasCheckpoint(stepKey: string): boolean {
    return this.priorCheckpoints.has(stepKey);
  }

  /**
   * Executes `fn` only if `stepKey` has not been checkpointed in an earlier attempt.
   * Commits durable JSON checkpoints over IPC before returning.
   */
  async step<T>(stepKey: string, fn: () => Promise<T> | T): Promise<T> {
    const existing = this.priorCheckpoints.get(stepKey);
    if (existing && existing.payload_ref.storage === "inline") {
      try {
        return JSON.parse(existing.payload_ref.body) as T;
      } catch {
        return existing.payload_ref.body as unknown as T;
      }
    }

    const result = await fn();
    const serialized = JSON.stringify(result ?? null);
    const digest = createHash("sha256").update(serialized, "utf8").digest("hex");

    const env = makeEnvelope(
      {
        type: "checkpoint_commit",
        step_key: stepKey,
        schema_version: 1,
        kind: "step",
        payload_ref: {
          storage: "inline",
          media_type: "application/json",
          body: serialized,
        },
        payload_digest: digest,
        request_digest: null,
        cost_nano_usd: 0,
      },
      {
        taskId: this.taskId,
        attemptEpoch: this.attemptEpoch,
        traceparent: this.traceparent,
      },
    );
    await this.ipc.request(env);

    this.priorCheckpoints.set(stepKey, {
      task_id: this.taskId,
      step_key: stepKey,
      attempt_epoch: this.attemptEpoch,
      schema_version: 1,
      kind: "step",
      payload_ref: {
        storage: "inline",
        media_type: "application/json",
        body: serialized,
      },
      payload_digest: digest,
      request_digest: null,
      cost_nano_usd: 0,
      created_at: new Date().toISOString(),
    });
    return result;
  }

  private gatewayClient(): OrbitClient {
    if (!this.gatewayUrl) {
      throw new OrbitError({
        code: "GATEWAY_UNCONFIGURED",
        message: "ORBIT_GATEWAY_URL is not set",
        retryable: false,
      });
    }
    return new OrbitClient({
      baseUrl: this.gatewayUrl,
      apiKey: this.taskToken ?? undefined,
    });
  }

  private taskHeaders(): Record<string, string> {
    return {
      "X-Orbit-Task-Id": this.taskId,
      "X-Orbit-Attempt-Epoch": String(this.attemptEpoch),
      ...this.authHeaders(),
    };
  }

  async stateWrite(params: {
    scope: StateScope;
    scopeId: string;
    key: string;
    value: unknown;
    expectedVersion: number;
    conflictPolicy?: ConflictPolicy;
    summary?: string;
    tags?: string[];
    embedding?: number[];
    embeddingModel?: string;
    ttlSecs?: number;
  }): Promise<StateEntryResponse> {
    const base = this.gatewayUrl;
    if (!base) {
      throw new OrbitError({
        code: "GATEWAY_UNCONFIGURED",
        message: "ORBIT_GATEWAY_URL is not set",
        retryable: false,
      });
    }
    const resp = await fetch(
      `${base}/v1/state/${params.scope}/${params.scopeId}/${params.key}`,
      {
        method: "PUT",
        headers: {
          "content-type": "application/json",
          ...this.taskHeaders(),
        },
        body: JSON.stringify({
          value: params.value,
          expected_version: params.expectedVersion,
          conflict_policy: params.conflictPolicy ?? "reject_stale",
          ...(params.summary !== undefined ? { summary: params.summary } : {}),
          ...(params.tags !== undefined ? { tags: params.tags } : {}),
          ...(params.embedding !== undefined ? { embedding: params.embedding } : {}),
          ...(params.embeddingModel !== undefined
            ? { embedding_model: params.embeddingModel }
            : {}),
          ...(params.ttlSecs !== undefined ? { ttl_seconds: params.ttlSecs } : {}),
        }),
      },
    );
    const data = (await resp.json()) as unknown;
    if (!resp.ok) {
      if (isApiErrorResponse(data)) throw errorFromApi(data);
      throw new OrbitError({
        code: `HTTP_${resp.status}`,
        message: JSON.stringify(data),
        retryable: resp.status >= 500 || resp.status === 429,
      });
    }
    return data as StateEntryResponse;
  }

  async stateRead(
    scope: StateScope,
    scopeId: string,
    key: string,
  ): Promise<StateEntryResponse> {
    const base = this.gatewayUrl;
    if (!base) {
      throw new OrbitError({
        code: "GATEWAY_UNCONFIGURED",
        message: "ORBIT_GATEWAY_URL is not set",
        retryable: false,
      });
    }
    const resp = await fetch(`${base}/v1/state/${scope}/${scopeId}/${key}`, {
      headers: this.taskHeaders(),
    });
    const data = (await resp.json()) as unknown;
    if (!resp.ok) {
      if (isApiErrorResponse(data)) throw errorFromApi(data);
      throw new OrbitError({
        code: `HTTP_${resp.status}`,
        message: JSON.stringify(data),
        retryable: resp.status >= 500 || resp.status === 429,
      });
    }
    return data as StateEntryResponse;
  }

  async stateSearch(params: {
    query: string;
    scopeKind?: StateScope;
    scopeId?: string;
    tags?: string[];
    limit?: number;
    hydrateTopK?: number;
    maxHydratedBytes?: number;
    queryEmbedding?: number[];
    rrfK?: number;
  }): Promise<SearchStateResponse> {
    return this.gatewayClient().searchState({
      query: params.query,
      scope_kind: params.scopeKind,
      scope_id: params.scopeId,
      tags: params.tags,
      limit: params.limit,
      hydrate_top_k: params.hydrateTopK,
      max_hydrated_bytes: params.maxHydratedBytes,
      query_embedding: params.queryEmbedding,
      rrf_k: params.rrfK,
    });
  }

  async quarantinedExtract(params: {
    untrustedText: string;
    extractionGoal: string;
    outputSchema: Record<string, unknown>;
    model?: string;
    routingPolicy?: Record<string, unknown>;
    policy?: QuarantinedExtractPolicy;
  }): Promise<QuarantinedExtractResponse> {
    return this.gatewayClient().quarantinedExtract({
      task_id: this.taskId,
      attempt_epoch: this.attemptEpoch,
      untrusted_text: params.untrustedText,
      extraction_goal: params.extractionGoal,
      output_schema: params.outputSchema,
      model: params.model,
      routing_policy: params.routingPolicy,
      policy: params.policy,
    });
  }

  async toolSearch(params: {
    query: string;
    maxResults?: number;
    includeSchemas?: boolean;
    sideEffectFilter?: "read_only" | "mutating";
  }): Promise<ToolSearchResponse> {
    return this.gatewayClient().searchTools({
      task_id: this.taskId,
      attempt_epoch: this.attemptEpoch,
      query: params.query,
      max_results: params.maxResults,
      include_schemas: params.includeSchemas,
      side_effect_filter: params.sideEffectFilter,
    });
  }

  async toolBatch(
    calls: Array<{
      tool_name: string;
      step_key?: string;
      arguments: Record<string, unknown>;
    }>,
    maxConcurrency?: number,
  ): Promise<ToolBatchResponse> {
    return this.gatewayClient().invokeToolBatch({
      task_id: this.taskId,
      attempt_epoch: this.attemptEpoch,
      calls,
      max_concurrency: maxConcurrency,
    });
  }

  async chatCompletions(
    req: ChatCompletionRequest,
  ): Promise<Record<string, unknown>> {
    return this.gatewayClient().chatCompletions(req, this.taskHeaders());
  }

  async *streamChatCompletions(
    req: ChatCompletionRequest,
  ): AsyncGenerator<ChatCompletionChunk> {
    yield* this.gatewayClient().streamChatCompletions(req, this.taskHeaders());
  }
}

export type AgentHandler = (ctx: TaskContext) => Promise<unknown> | unknown;

const handlerCache = new Map<string, AgentHandler>();

export async function loadHandler(entrypoint: string): Promise<AgentHandler> {
  const cached = handlerCache.get(entrypoint);
  if (cached) return cached;

  const sepIdx = entrypoint.includes("#")
    ? entrypoint.lastIndexOf("#")
    : entrypoint.lastIndexOf(":");
  if (sepIdx <= 1 || sepIdx === entrypoint.length - 1) {
    throw new Error(
      `invalid TypeScript/Node entrypoint '${entrypoint}' (expected 'path/to/mod.js:fnName')`,
    );
  }
  const modSpec = entrypoint.slice(0, sepIdx);
  const fnName = entrypoint.slice(sepIdx + 1);
  const baseDir = process.env.ORBIT_TS_AGENT_ROOT ?? process.cwd();
  const absPath = path.isAbsolute(modSpec)
    ? modSpec
    : path.resolve(baseDir, modSpec);
  const mod = (await import(pathToFileURL(absPath).href)) as Record<
    string,
    unknown
  >;
  const fn = mod[fnName];
  if (typeof fn !== "function") {
    throw new Error(
      `entrypoint export '${fnName}' is not a function in '${absPath}'`,
    );
  }
  const handler = fn as AgentHandler;
  handlerCache.set(entrypoint, handler);
  return handler;
}

function parseArgs(argv: string[]): {
  entrypoint?: string;
  warm: boolean;
  maxConcurrent: number;
} {
  let entrypoint: string | undefined;
  let warm = false;
  let maxConcurrent = 1;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--warm") {
      warm = true;
    } else if (arg === "--entrypoint" && i + 1 < argv.length) {
      entrypoint = argv[i + 1];
      i += 1;
    } else if (arg === "--max-concurrent" && i + 1 < argv.length) {
      maxConcurrent = Math.max(1, Number.parseInt(argv[i + 1] ?? "1", 10) || 1);
      i += 1;
    }
  }
  return { entrypoint, warm, maxConcurrent };
}

export async function runWorkerMain(argv: string[] = process.argv.slice(2)): Promise<void> {
  const { entrypoint: cliEntrypoint, warm, maxConcurrent } = parseArgs(argv);
  const ipcAddr = process.env.ORBIT_IPC_ADDR;
  const workerId = process.env.ORBIT_WORKER_ID;
  const runtime = process.env.ORBIT_RUNTIME ?? "node";
  const gatewayUrl = process.env.ORBIT_GATEWAY_URL ?? "";
  const workerTags = (process.env.ORBIT_WORKER_TAGS ?? "")
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s.length > 0);

  if (!ipcAddr || !workerId) {
    throw new Error("ORBIT_IPC_ADDR and ORBIT_WORKER_ID env vars are required");
  }

  const conn = await OrbitIpcConnection.connect(ipcAddr);
  const activeContexts = new Map<string, TaskContext>();
  let draining = false;

  await conn.request(
    makeEnvelope({
      type: "worker_register",
      worker_id: workerId,
      runtime,
      pid: process.pid,
      capabilities: [],
      max_concurrent_tasks: warm ? maxConcurrent : 1,
      capabilities_tags: workerTags,
    }),
  );

  const hbTimer = setInterval(() => {
    void conn
      .send(
        makeEnvelope({
          type: "worker_heartbeat",
          worker_id: workerId,
          active_tasks: Array.from(activeContexts.keys()),
        }),
      )
      .catch(() => {});
  }, 500);
  hbTimer.unref();

  const runDispatch = async (env: IpcEnvelope): Promise<void> => {
    if (env.payload.type !== "task_dispatch") return;
    const msg = env.payload;
    const ctx = new TaskContext({
      taskId: msg.task_id,
      attemptEpoch: msg.attempt_epoch,
      input: msg.input,
      checkpoints: msg.checkpoints ?? [],
      executionMode: msg.execution_mode ?? "live",
      forkAfterStep: msg.fork_after_step ?? null,
      traceparent: env.traceparent ?? null,
      dependencyOutputs: msg.dependency_outputs ?? {},
      barrierResults: msg.barrier_results ?? {},
      ipc: conn,
      gatewayUrl,
      taskToken: msg.task_token ?? null,
    });
    activeContexts.set(msg.task_id, ctx);

    try {
      const targetEp =
        msg.entrypoint.trim().length > 0 ? msg.entrypoint : cliEntrypoint;
      if (!targetEp) {
        throw new Error("missing entrypoint for task execution");
      }
      const handler = await loadHandler(targetEp);
      const output = await handler(ctx);
      await conn.request(
        makeEnvelope(
          { type: "task_complete", output: output ?? null },
          {
            taskId: msg.task_id,
            attemptEpoch: msg.attempt_epoch,
            traceparent: env.traceparent ?? null,
          },
        ),
      );
    } catch (err) {
      const e =
        err instanceof OrbitError
          ? { code: err.code, message: err.message, retryable: err.retryable }
          : {
              code: "NODE_WORKER_ERROR",
              message: err instanceof Error ? err.message : String(err),
              retryable: false,
            };
      await conn
        .request(
          makeEnvelope(
            {
              type: "task_fail",
              code: e.code,
              message: e.message,
              retryable: e.retryable,
            },
            {
              taskId: msg.task_id,
              attemptEpoch: msg.attempt_epoch,
              traceparent: env.traceparent ?? null,
            },
          ),
        )
        .catch(() => {});
    } finally {
      activeContexts.delete(msg.task_id);
      if (!warm || (draining && activeContexts.size === 0)) {
        conn.close();
      }
    }
  };

  const inflight = new Set<Promise<void>>();
  try {
    while (true) {
      const msg = await conn.nextServerMessage();
      if (!msg) break;
      if (msg.payload.type === "task_dispatch") {
        const p = runDispatch(msg).finally(() => {
          inflight.delete(p);
        });
        inflight.add(p);
        if (!warm) {
          await p;
          break;
        }
      } else if (msg.payload.type === "task_cancel") {
        const ctx = activeContexts.get(msg.payload.task_id);
        ctx?.cancel();
      } else if (msg.payload.type === "worker_shutdown") {
        draining = true;
        if (activeContexts.size === 0) break;
      }
    }
    if (inflight.size > 0) {
      await Promise.allSettled(inflight);
    }
  } finally {
    clearInterval(hbTimer);
    conn.close();
  }
}

const isEntrypoint =
  typeof process.argv[1] === "string" &&
  pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url;

if (isEntrypoint) {
  runWorkerMain().catch((err) => {
    console.error("[orbit-ts-worker] fatal:", err);
    process.exit(1);
  });
}
