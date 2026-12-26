import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";
import { OrbitClient } from "../src/index.js";

test("OrbitClient wire contracts match orbit-api router and handlers", async () => {
  const seen: Array<{ method: string; url: string; body: unknown }> = [];

  const server = http.createServer(async (req, res) => {
    const chunks: Buffer[] = [];
    for await (const c of req) {
      chunks.push(Buffer.from(c));
    }
    const raw = Buffer.concat(chunks).toString("utf8");
    const body = raw.length > 0 ? (JSON.parse(raw) as unknown) : undefined;
    const method = req.method ?? "GET";
    const url = req.url ?? "/";
    seen.push({ method, url, body });

    res.setHeader("content-type", "application/json");

    if (method === "POST" && url === "/v1/state/search") {
      res.end(
        JSON.stringify({
          query: "billing",
          total_hits: 1,
          hits: [
            {
              scope: "workflow",
              scope_id: "wf-1",
              key: "design_doc",
              version: 1,
              summary: "Billing service architecture",
              tags: ["billing"],
              snippet: "...billing service...",
              score: 1.5,
              offloaded: false,
              artifact_ref: null,
              taint_state: { status: "clean" },
              updated_at: "2026-12-20T00:00:00Z",
            },
          ],
          tainted_by_results: false,
          taint_sources: [],
        }),
      );
      return;
    }

    if (method === "GET" && url === "/v1/health") {
      res.end(
        JSON.stringify({
          status: "ok",
          sqlite_version: "3.54.1",
          sqlite_min_supported: "3.54.0",
          sqlite_journal_mode: "wal",
          sqlite_synchronous: "full",
          storage_status: "ok",
          active_tasks: 0,
          queued_tasks: 0,
          max_concurrency: 4,
        }),
      );
      return;
    }

    if (method === "GET" && url === "/v1/agents/agent-1") {
      res.end(
        JSON.stringify({
          agents: [
            {
              agent_id: "agent-1",
              version: "1.0.0",
              name: "demo-agent",
              runtime: "mock",
              entrypoint: "mock",
              status: "active",
              checkpoint_schema_version: 1,
              created_at: "2026-12-20T00:00:00Z",
            },
          ],
        }),
      );
      return;
    }

    if (method === "GET" && url === "/v1/executions/exec-1/checkpoints") {
      res.end(
        JSON.stringify([
          {
            task_id: "exec-1",
            step_key: "prepare",
            attempt_epoch: 1,
            schema_version: 1,
            kind: "step",
            payload_ref: { storage: "inline", media_type: "application/json", body: '{"ok":true}' },
            payload_digest: "a".repeat(64),
            request_digest: null,
            cost_nano_usd: 0,
            created_at: "2026-12-20T00:00:00Z",
          },
        ]),
      );
      return;
    }

    if (method === "POST" && url === "/v1/tasks") {
      res.statusCode = 201;
      res.end(
        JSON.stringify({
          task_id: "task-1",
          workflow_id: "wf-1",
          agent_id: "agent-1",
          agent_version: "1.0.0",
          state: "queued",
          attempt_epoch: 0,
          priority: "normal",
          budget_usage: {
            cost_nano_usd: 0,
            input_tokens: 0,
            output_tokens: 0,
            model_calls: 0,
            tool_calls: 0,
            runtime_seconds: 0,
          },
          created_at: "2026-12-20T00:00:00Z",
          updated_at: "2026-12-20T00:00:00Z",
        }),
      );
      return;
    }

    if (method === "GET" && url.startsWith("/v1/state")) {
      res.end(JSON.stringify([]));
      return;
    }

    res.statusCode = 404;
    res.end(JSON.stringify({ code: "NOT_FOUND", message: `unexpected ${method} ${url}`, retryable: false }));
  });

  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const addr = server.address();
  assert(addr && typeof addr !== "string");
  const client = new OrbitClient({ baseUrl: `http://127.0.0.1:${addr.port}` });

  try {
    const h = await client.health();
    assert.equal(h.status, "ok");

    const agentList = await client.getAgent("agent-1");
    assert.equal(agentList.agents.length, 1);
    assert.equal(agentList.agents[0]?.agent_id, "agent-1");

    const cps = await client.getCheckpoints("exec-1");
    assert.equal(Array.isArray(cps), true);
    assert.equal(cps.length, 1);
    assert.equal(cps[0]?.step_key, "prepare");

    const task = await client.submitTask({
      workflow_id: "wf-1",
      agent_id: "agent-1",
      agent_version: "1.0.0",
      idempotency_key: "k-1",
      input: { hello: "world" },
    });
    assert.equal(task.task_id, "task-1");

    const states = await client.listState({ scope: "workflow", scopeId: "wf-1" });
    assert.deepEqual(states, []);

    const search = await client.searchState({ query: "billing", scope: "workflow", scope_id: "wf-1" });
    assert.equal(search.total_hits, 1);
    assert.equal(search.hits[0]?.key, "design_doc");

    assert.deepEqual(
      seen.map((s) => `${s.method} ${s.url}`),
      [
        "GET /v1/health",
        "GET /v1/agents/agent-1",
        "GET /v1/executions/exec-1/checkpoints",
        "POST /v1/tasks",
        "GET /v1/state?scope_kind=workflow&scope_id=wf-1",
        "POST /v1/state/search",
      ],
    );

    seen.length = 0;
    let seenWriteBody = "";
    server.removeAllListeners("request");
    server.on("request", (req, res) => {
      const chunks: Buffer[] = [];
      req.on("data", (c) => chunks.push(c));
      req.on("end", () => {
        const rawBody = Buffer.concat(chunks).toString("utf8");
        seen.push({
          method: req.method ?? "",
          url: req.url ?? "",
          body: rawBody ? JSON.parse(rawBody) : undefined,
        });
        if (req.method === "PUT" && req.url?.startsWith("/v1/state/")) {
          seenWriteBody = rawBody;
          res.writeHead(200, { "content-type": "application/json" });
          res.end(JSON.stringify({ key: "k1", version: 1, value: { ok: true }, ttl_seconds: 120 }));
          return;
        }
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ ok: true }));
      });
    });

    await client.writeState("workflow", "wf-1", "k1", { value: { ok: true }, ttl_seconds: 120 });
    assert.ok(seenWriteBody.includes('"ttl_seconds":120'));
    await client.runVerification({
      workflow_id: "wf-1",
      target_output: { answer: "ok" },
      policy: { checks: [] },
    });
    await client.createApiKey("t1", { name: "ci-key", roles: ["operator"], expires_in_seconds: 3600 });
    await client.exportAudit({ since: "2026-01-01T00:00:00Z", limit: 50 });

    assert.deepEqual(
      seen.map((s) => `${s.method} ${s.url}`),
      [
        "PUT /v1/state/workflow/wf-1/k1",
        "POST /v1/verifications/run",
        "POST /v1/auth/keys",
        "GET /v1/audit/export?since=2026-01-01T00%3A00%3A00Z&limit=50",
      ],
    );
  } finally {
    await new Promise<void>((resolve, reject) => server.close((e) => (e ? reject(e) : resolve())));
  }
});
