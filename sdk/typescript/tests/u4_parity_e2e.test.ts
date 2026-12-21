import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  OrbitClient,
  OrbitLangGraphCheckpointer,
  StaleEpochError,
  createOrbitVercelProviderConfig,
  verifyOrbitWebhookSignature,
} from "../src/index.js";

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      if (!addr || typeof addr === "string") {
        srv.close();
        reject(new Error("failed to bind ephemeral port"));
        return;
      }
      const p = addr.port;
      srv.close(() => resolve(p));
    });
  });
}

function findOrbitdBin(): string {
  const exe = process.platform === "win32" ? "orbitd.exe" : "orbitd";
  const cwd = process.cwd();
  const candidates = [
    path.resolve(cwd, "../../target/release", exe),
    path.resolve(cwd, "../../target/debug", exe),
    path.resolve(cwd, "target/release", exe),
    path.resolve(cwd, "target/debug", exe),
  ];
  for (const c of candidates) {
    if (existsSync(c)) return c;
  }
  throw new Error(`orbitd binary not found in: ${candidates.join(", ")}`);
}

async function waitForHealth(baseUrl: string, timeoutMs = 15_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(`${baseUrl}/v1/health`);
      if (r.ok) return;
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("orbitd failed to become healthy");
}

test("Phase U4.2 TypeScript SDK full parity E2E against release orbitd", async () => {
  const workerSecret = "ts-u42-secret-123";
  const capturedPushes = new Map<
    string,
    { rawBody: string; sig: string; body: Record<string, unknown> }
  >();

  // 1. Mock upstream OpenAI SSE server
  const llmServer = http.createServer(async (req, res) => {
    const chunks: Buffer[] = [];
    for await (const c of req) chunks.push(Buffer.from(c));
    if (req.url === "/v1/embeddings") {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(
        JSON.stringify({
          object: "list",
          model: "ts-sse-model",
          data: [{ object: "embedding", index: 0, embedding: [0.5, 0.5] }],
          usage: { prompt_tokens: 4, total_tokens: 4 },
        }),
      );
      return;
    } else if (req.url === "/v1/chat/completions") {
      const bodyStr = Buffer.concat(chunks).toString("utf8");
      const reqJson = JSON.parse(bodyStr || "{}");
      if (reqJson.stream === false) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(
          JSON.stringify({
            id: "cmpl-ts-sync",
            model: "ts-sse-model",
            choices: [
              {
                index: 0,
                message: { role: "assistant", content: "TS Responses OK" },
                finish_reason: "stop",
              },
            ],
            usage: { prompt_tokens: 6, completion_tokens: 3, total_tokens: 9 },
          }),
        );
        return;
      }
      res.writeHead(200, {
        "content-type": "text/event-stream",
        "cache-control": "no-cache",
      });
      const f1 = JSON.stringify({
        id: "cmpl-ts-1",
        object: "chat.completion.chunk",
        model: "ts-sse-model",
        choices: [{ index: 0, delta: { role: "assistant", content: "Hello " }, finish_reason: null }],
      });
      const f2 = JSON.stringify({
        id: "cmpl-ts-1",
        object: "chat.completion.chunk",
        model: "ts-sse-model",
        choices: [{ index: 0, delta: { content: "ORBIT SSE!" }, finish_reason: "stop" }],
        usage: { prompt_tokens: 5, completion_tokens: 3, total_tokens: 8 },
      });
      // Split frame across writes to test arbitrary chunk boundaries
      res.write(`data: ${f1.slice(0, 20)}`);
      res.write(`${f1.slice(20)}\n\n`);
      res.write(`data: ${f2}\n\ndata: [DONE]\n\n`);
      res.end();
      return;
    }
    res.writeHead(404).end();
  });
  await new Promise<void>((r) => llmServer.listen(0, "127.0.0.1", r));
  const llmPort = (llmServer.address() as net.AddressInfo).port;

  // 2. Mock serverless http_push endpoint
  const pushServer = http.createServer(async (req, res) => {
    const chunks: Buffer[] = [];
    for await (const c of req) chunks.push(Buffer.from(c));
    const rawBody = Buffer.concat(chunks).toString("utf8");
    const sig = String(req.headers["x-orbit-signature"] ?? "");
    const body = JSON.parse(rawBody) as Record<string, unknown>;
    capturedPushes.set(String(body.task_id), { rawBody, sig, body });
    res.writeHead(202, { "content-type": "application/json" });
    res.end(JSON.stringify({ accepted: true }));
  });
  await new Promise<void>((r) => pushServer.listen(0, "127.0.0.1", r));
  const pushPort = (pushServer.address() as net.AddressInfo).port;

  const orbitPort = await freePort();
  const baseUrl = `http://127.0.0.1:${orbitPort}`;
  const dataDir = mkdtempSync(path.join(os.tmpdir(), "orbit-ts-u42-"));
  let proc: ChildProcess | null = null;

  try {
    proc = spawn(findOrbitdBin(), [], {
      env: {
        ...process.env,
        ORBIT_BIND_ADDR: `127.0.0.1:${orbitPort}`,
        ORBIT_DATA_DIR: dataDir,
        ORBIT_LLM_BASE_URL: `http://127.0.0.1:${llmPort}/v1`,
        ORBIT_ALLOW_LOCAL_HTTP_PUSH: "1",
        ORBIT_WORKER_AUTH_TOKEN: workerSecret,
        OPENAI_API_KEY: "sk-ts-mock-key",
      },
      stdio: "ignore",
    });

    await waitForHealth(baseUrl);
    const client = new OrbitClient({ baseUrl });

    // Unit check: verifyOrbitWebhookSignature
    assert.equal(verifyOrbitWebhookSignature("sec", "hello", "bad"), false);
    assert.equal(verifyOrbitWebhookSignature("sec", "hello", "sha256=deadbeef"), false);

    // Unit check: createOrbitVercelProviderConfig
    const vercelCfg = createOrbitVercelProviderConfig({
      baseUrl,
      taskId: "t-1",
      attemptEpoch: 2,
      taskToken: "tok-123",
    });
    assert.equal(vercelCfg.baseURL, `${baseUrl}/v1`);
    assert.equal(vercelCfg.headers["x-orbit-task-id"], "t-1");
    assert.equal(vercelCfg.headers["x-orbit-attempt-epoch"], "2");
    assert.equal(vercelCfg.includeUsage, true);

    // 1. Register http_push agent + model + submit task first so we have a live task context
    const wfId = crypto.randomUUID();
    const exp = new Date(Date.now() + 3600_000).toISOString();
    const agentId = crypto.randomUUID();
    const reqCaps = [
      {
        grant_id: crypto.randomUUID(),
        capability: { kind: "llm" as const, model: "ts-sse-model" },
        expires_at: exp,
      },
      {
        grant_id: crypto.randomUUID(),
        capability: { kind: "state_read" as const, namespace: "*" },
        expires_at: exp,
      },
      {
        grant_id: crypto.randomUUID(),
        capability: { kind: "state_write" as const, namespace: "*" },
        expires_at: exp,
      },
    ];
    await client.registerAgent({
      agent_id: agentId,
      version: "1.0.0",
      name: "ts-http-push-agent",
      runtime: "http_push",
      entrypoint: `http://127.0.0.1:${pushPort}/hook`,
      capability_ceiling: reqCaps,
      default_budget: {},
      checkpoint_schema_version: 1,
    });

    // Register model for SSE streaming test
    await fetch(`${baseUrl}/v1/models`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        model_id: "ts-sse-model",
        provider: "openai",
        display_name: "ts-sse-model",
        capabilities: ["coding"],
        context_window_tokens: 8192,
        cost_tier: "economy",
        input_nano_usd_per_token: 10,
        output_nano_usd_per_token: 10,
        expected_latency_ms: 50,
      }),
    });

    const task = await client.submitTask({
      agent_id: agentId,
      agent_version: "1.0.0",
      workflow_id: wfId,
      priority: "normal",
      idempotency_key: `ts-hp-${crypto.randomUUID()}`,
      input: { hello: "ts" },
      requested_capabilities: reqCaps.map((c) => ({ ...c, grant_id: crypto.randomUUID() })),
    });

    // Wait for http_push dispatch
    const pushDeadline = Date.now() + 10_000;
    while (!capturedPushes.has(task.task_id) && Date.now() < pushDeadline) {
      await new Promise((r) => setTimeout(r, 50));
    }
    const pushed = capturedPushes.get(task.task_id);
    assert.ok(pushed, "expected http_push dispatch");
    assert.equal(
      verifyOrbitWebhookSignature(workerSecret, pushed.rawBody, pushed.sig),
      true,
    );
    const pushedEpoch = Number(pushed.body.attempt_epoch);
    const pushedToken = String(pushed.body.task_token);
    const taskHeaders = {
      "x-orbit-task-id": task.task_id,
      "x-orbit-attempt-epoch": String(pushedEpoch),
      authorization: `Bearer ${pushedToken}`,
    };

    // 2. Hybrid Memory RRF + hydrate_top_k
    await client.writeState(
      "workflow",
      wfId,
      "vec_doc_1",
      {
        value: { architecture: "hybrid-rrf", latency_ms: 12 },
        expected_version: 0,
        summary: "Semantic vector architecture document",
        tags: ["memory", "vector"],
        embedding: [1.0, 0.0, 0.0, 0.0],
        embedding_model: "test-emb",
      },
      taskHeaders,
    );
    await client.writeState(
      "workflow",
      wfId,
      "vec_doc_2",
      {
        value: { architecture: "orthogonal-other" },
        expected_version: 0,
        summary: "Completely orthogonal entry",
        tags: ["other"],
        embedding: [0.0, 1.0, 0.0, 0.0],
        embedding_model: "test-emb",
      },
      taskHeaders,
    );

    const searchRes = await client.searchState({
      query: "nonexistent_lexical_token",
      scope_kind: "workflow",
      scope_id: wfId,
      query_embedding: [0.99, 0.01, 0.0, 0.0],
      hydrate_top_k: 1,
    });
    const firstHit = searchRes.hits[0];
    assert.ok(firstHit);
    assert.equal(firstHit.key, "vec_doc_1");
    assert.ok(
      firstHit.match_mode === "vector" ||
        firstHit.match_mode === "hybrid_rrf",
      `unexpected match_mode: ${firstHit.match_mode}`,
    );
    assert.deepEqual(firstHit.hydrated_value, {
      architecture: "hybrid-rrf",
      latency_ms: 12,
    });

    // 3. Persistent steering lifecycle
    const dir = await client.steerTask(task.task_id, {
      message: "Always cite sources",
      persistent: true,
    });
    assert.equal(dir.persistent, true);
    const listed = await client.listSteering(task.task_id);
    assert.ok(listed.directives.some((d) => d.directive_id === dir.directive_id && d.persistent));
    const cleared = await client.clearSteeringDirective(task.task_id, dir.directive_id);
    assert.equal(cleared.cleared, true);

    // 4. Streaming SSE client (streamChatCompletions)
    let streamedText = "";
    for await (const chunk of client.streamChatCompletions(
      {
        model: "ts-sse-model",
        messages: [{ role: "user", content: "hi" }],
      },
      taskHeaders,
    )) {
      const delta = chunk.choices?.[0]?.delta?.content;
      if (delta) streamedText += delta;
    }
    assert.equal(streamedText, "Hello ORBIT SSE!");

    // 4b. Option B: responsesCreate + createEmbeddings
    const respObj = await client.responsesCreate(
      { model: "ts-sse-model", input: "Ping from TS", instructions: "Brief" },
      taskHeaders,
    );
    assert.equal(respObj.object, "response");
    assert.equal(respObj.output_text, "TS Responses OK");

    const embObj = await client.createEmbeddings(
      { model: "ts-sse-model", input: "ORBIT TS vector" },
      taskHeaders,
    );
    assert.equal(embObj.object, "list");

    // 5. LangGraph.js Durable Checkpointer against live orbitd blackboard (while task is running)
    const checkpointer = new OrbitLangGraphCheckpointer({
      client,
      workflowId: wfId,
      headers: taskHeaders,
    });
    const cfg1 = await checkpointer.put(
      { configurable: { thread_id: "lg-thread-1" } },
      { id: "cp-1", step: 1 },
      { source: "ts-test" },
    );
    await checkpointer.putWrites(cfg1, [["messages", { text: "hi" }]], "node-a");
    const tuple = await checkpointer.getTuple({
      configurable: { thread_id: "lg-thread-1" },
    });
    assert.ok(tuple);
    assert.equal(tuple.checkpoint.id, "cp-1");
    assert.equal(tuple.pendingWrites?.length, 1);

    const listedTuples = [];
    for await (const item of checkpointer.list({
      configurable: { thread_id: "lg-thread-1" },
    })) {
      listedTuples.push(item);
    }
    assert.equal(listedTuples.length, 1);

    // 6. Stale epoch throws StaleEpochError, valid epoch completes task
    await assert.rejects(
      () =>
        client.workerComplete(
          task.task_id,
          0,
          { bad: true },
          pushedToken,
        ),
      (err: unknown) => err instanceof StaleEpochError,
    );

    const completed = await client.workerComplete(
      task.task_id,
      pushedEpoch,
      { ok: true, text: streamedText },
      pushedToken,
    );
    assert.equal(completed.state, "completed");
  } finally {
    if (proc && proc.exitCode === null) {
      const exited = new Promise<void>((resolve) => proc!.once("exit", () => resolve()));
      proc.kill();
      await Promise.race([exited, new Promise<void>((r) => setTimeout(r, 3000))]);
    }
    llmServer.close();
    pushServer.close();
    try {
      rmSync(dataDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    } catch {
      // ignore temp cleanup races on Windows
    }
  }
});
