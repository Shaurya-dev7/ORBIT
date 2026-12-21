#!/usr/bin/env node
/**
 * Zero-dependency live HTTP contract smoke test against a running orbitd instance.
 * Usage: node sdk/typescript/scripts/live_contract_smoke.mjs --base-url http://127.0.0.1:8080
 */

import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";

function parseBaseUrl(argv) {
  const idx = argv.indexOf("--base-url");
  if (idx !== -1 && argv[idx + 1]) {
    return argv[idx + 1].replace(/\/+$/, "");
  }
  return "http://127.0.0.1:8080";
}

async function jsonReq(baseUrl, method, path, body) {
  const resp = await fetch(`${baseUrl}${path}`, {
    method,
    headers: body !== undefined ? { "content-type": "application/json" } : {},
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const text = await resp.text();
  const data = text.length > 0 ? JSON.parse(text) : undefined;
  return { status: resp.status, ok: resp.ok, data };
}

async function main() {
  const baseUrl = parseBaseUrl(process.argv.slice(2));
  const health = await jsonReq(baseUrl, "GET", "/v1/health");
  assert.equal(health.status, 200, `health failed: ${JSON.stringify(health)}`);
  assert.equal(health.data.status, "ok");

  const agentId = randomUUID();
  const reg = await jsonReq(baseUrl, "POST", "/v1/agents", {
    agent_id: agentId,
    version: "1.0.0",
    name: "ts-live-smoke-mock",
    runtime: "mock",
    entrypoint: "mock",
    capability_ceiling: [],
    default_budget: { cost_nano_usd: 1_000_000 },
    checkpoint_schema_version: 1,
  });
  assert.ok(reg.ok, `registerAgent failed: ${JSON.stringify(reg)}`);

  const getAg = await jsonReq(baseUrl, "GET", `/v1/agents/${agentId}`);
  assert.equal(getAg.status, 200);
  assert.ok(Array.isArray(getAg.data.agents), "GET /v1/agents/{id} must return { agents: [...] }");
  assert.equal(getAg.data.agents[0].agent_id, agentId);

  const workflowId = randomUUID();
  const sub = await jsonReq(baseUrl, "POST", "/v1/tasks", {
    workflow_id: workflowId,
    agent_id: agentId,
    agent_version: "1.0.0",
    idempotency_key: `ts-smoke-${randomUUID()}`,
    priority: "normal",
    input: { steps: 1, sleep_ms: 10 },
    requested_capabilities: [],
  });
  assert.equal(sub.status, 201, `submitTask failed: ${JSON.stringify(sub)}`);
  const taskId = sub.data.task_id;

  const deadline = Date.now() + 15_000;
  let state = sub.data.state;
  while (Date.now() < deadline && !["completed", "failed", "cancelled"].includes(state)) {
    await new Promise((r) => setTimeout(r, 100));
    const tk = await jsonReq(baseUrl, "GET", `/v1/tasks/${taskId}`);
    state = tk.data.state;
  }
  assert.equal(state, "completed", `task did not complete (state=${state})`);

  const cps = await jsonReq(baseUrl, "GET", `/v1/executions/${taskId}/checkpoints`);
  assert.equal(cps.status, 200);
  assert.ok(Array.isArray(cps.data), "GET /v1/executions/{id}/checkpoints must return bare array");

  const rep = await jsonReq(baseUrl, "POST", `/v1/executions/${taskId}/replay`, {
    mode: "recorded_replay",
  });
  assert.ok(rep.ok, `replay failed: ${JSON.stringify(rep)}`);
  assert.equal(rep.data.source_task_id, taskId);

  console.log(
    JSON.stringify({
      ok: true,
      baseUrl,
      agentId,
      taskId,
      checkpointsCount: cps.data.length,
      replayTaskId: rep.data.replay_task_id,
    }),
  );
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
