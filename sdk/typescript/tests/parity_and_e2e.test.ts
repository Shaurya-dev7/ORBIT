import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  IpcFrameError,
  MAX_IPC_FRAME_BYTES,
  OrbitClient,
  OrbitError,
  PROTOCOL_VERSION,
  drainFrames,
  encodeFrame,
  type ApiErrorResponse,
  type IpcEnvelope,
  type RegisterAgentRequest,
  type SubmitTaskRequest,
  type TaskResponse,
} from "../src/index.js";

function findRepoRoot(): string {
  let cur = path.dirname(fileURLToPath(import.meta.url));
  for (let i = 0; i < 8; i += 1) {
    if (fs.existsSync(path.join(cur, "protocol", "schemas", "v1"))) {
      return cur;
    }
    const parent = path.dirname(cur);
    if (parent === cur) break;
    cur = parent;
  }
  throw new Error("unable to locate repository root containing protocol/schemas/v1");
}

function findOrbitdBin(repoRoot: string): string {
  if (process.env.ORBITD_BIN && fs.existsSync(process.env.ORBITD_BIN)) {
    return process.env.ORBITD_BIN;
  }
  const exe = process.platform === "win32" ? "orbitd.exe" : "orbitd";
  for (const profile of ["debug", "release"]) {
    const candidate = path.join(repoRoot, "target", profile, exe);
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }
  throw new Error("orbitd binary not found — run `cargo build --bin orbitd` first");
}

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      if (!addr || typeof addr === "string") {
        srv.close(() => reject(new Error("failed to allocate port")));
        return;
      }
      const port = addr.port;
      srv.close((err) => (err ? reject(err) : resolve(port)));
    });
  });
}

async function waitCompleted(
  client: OrbitClient,
  taskId: string,
  timeoutMs = 20_000,
  logPath?: string,
): Promise<TaskResponse> {
  const deadline = Date.now() + timeoutMs;
  let lastState = "unknown";
  let lastEpoch = -1;
  while (Date.now() < deadline) {
    const dto = await client.getTask(taskId);
    lastState = dto.state;
    lastEpoch = dto.attempt_epoch;
    if (dto.state === "completed") return dto;
    if (dto.state === "failed" || dto.state === "cancelled") {
      throw new Error(`task ${taskId} ended in ${dto.state}: ${JSON.stringify(dto.output)}`);
    }
    await new Promise((r) => setTimeout(r, 50));
  }
  let logInfo = "";
  if (logPath && fs.existsSync(logPath)) {
    const nonHttp = fs
      .readFileSync(logPath, "utf8")
      .split(/\r?\n/)
      .filter((line) => line.trim().length > 0 && !line.includes("http request"))
      .slice(-60)
      .join("\n");
    logInfo = `\n--- orbitd.log (non-http) ---\n${nonHttp}`;
  }
  throw new Error(
    `timed out waiting for task ${taskId} (lastState=${lastState}, epoch=${lastEpoch})${logInfo}`,
  );
}

test("golden v1 schema fixtures parity and IPC frame limits", () => {
  const repoRoot = findRepoRoot();
  const schemaDir = path.join(repoRoot, "protocol", "schemas", "v1");

  const apiErr = JSON.parse(
    fs.readFileSync(path.join(schemaDir, "api_error_response.json"), "utf8"),
  ) as ApiErrorResponse;
  const wrappedErr = new OrbitError(apiErr);
  assert.equal(wrappedErr.code, "STALE_EPOCH");
  assert.equal(wrappedErr.retryable, false);

  const regReq = JSON.parse(
    fs.readFileSync(path.join(schemaDir, "register_agent_request.json"), "utf8"),
  ) as RegisterAgentRequest;
  assert.equal(regReq.runtime, "python");
  assert.equal(regReq.checkpoint_schema_version, 1);

  const submitReq = JSON.parse(
    fs.readFileSync(path.join(schemaDir, "submit_task_request.json"), "utf8"),
  ) as SubmitTaskRequest;
  assert.equal(submitReq.priority, "high");
  assert.equal(submitReq.idempotency_key, "submit-001");

  const env = JSON.parse(
    fs.readFileSync(path.join(schemaDir, "ipc_envelope_dispatch.json"), "utf8"),
  ) as IpcEnvelope;
  assert.equal(env.protocol_version, PROTOCOL_VERSION);
  assert.equal(env.payload.type, "task_dispatch");

  const encoded = encodeFrame(env);
  const { envelopes, remainder } = drainFrames(encoded);
  assert.equal(remainder.byteLength, 0);
  assert.equal(envelopes.length, 1);
  assert.deepEqual(envelopes[0], env);

  const oversized: IpcEnvelope = {
    ...env,
    payload: {
      type: "task_complete",
      output: { pad: "A".repeat(MAX_IPC_FRAME_BYTES) },
    },
  };
  assert.throws(() => encodeFrame(oversized), IpcFrameError);
});

test("TypeScript Node worker crash-recovery, secret scrubbing, and mixed-language DAG E2E", async () => {
  const repoRoot = findRepoRoot();
  const orbitdBin = findOrbitdBin(repoRoot);
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "orbit-ts-e2e-"));
  const dataDir = path.join(tmpDir, "data");
  const logPath = path.join(tmpDir, "orbitd.log");
  const tsAgentPath = path.join(tmpDir, "ts_agents.mjs");
  const pyAgentPath = path.join(tmpDir, "py_agents.py");

  fs.writeFileSync(
    tsAgentPath,
    `import fs from "node:fs";
export async function crashRecoverAgent(ctx) {
  if (process.env.OPENAI_API_KEY) {
    throw new Error("OPENAI_API_KEY leaked into TypeScript worker env!");
  }
  const step1 = await ctx.step("prepare", () => {
    fs.appendFileSync(ctx.input.markerFile, "1\\n");
    return { prepared: true, marker: "ok" };
  });
  if (ctx.attemptEpoch === 1) {
    process.exit(42);
  }
  const step2 = await ctx.step("finalize", () => ({ done: true, epoch: ctx.attemptEpoch }));
  return { step1, step2, finalEpoch: ctx.attemptEpoch };
}

export async function tsDagProducer(ctx) {
  const wfId = String(ctx.input.workflow_id);
  const entry = await ctx.stateWrite({
    scope: "workflow",
    scopeId: wfId,
    key: "cross_lang_handoff",
    value: { from: "typescript", value: 41 },
    expectedVersion: 0,
    conflictPolicy: "reject_stale",
  });
  return { produced: true, version: entry.version };
}

export async function tsDagConsumer(ctx) {
  const wfId = String(ctx.input.workflow_id);
  const entry = await ctx.stateRead("workflow", wfId, "cross_lang_handoff");
  return { receivedFrom: entry.value.from, total: entry.value.value + 1 };
}
`,
    "utf8",
  );

  fs.writeFileSync(
    pyAgentPath,
    `from orbit_sdk import StateScope, TaskContext
def py_dag_consumer(ctx: TaskContext) -> dict:
    wf_id = str(ctx.input["workflow_id"])
    entry = ctx.state_read(StateScope.WORKFLOW, wf_id, "cross_lang_handoff")
    return {"consumer": "python", "from": entry.value["from"], "answer": entry.value["value"] + 1}
`,
    "utf8",
  );

  const port = await freePort();
  const baseUrl = `http://127.0.0.1:${port}`;
  const tsRunner = path.join(repoRoot, "sdk", "typescript", "dist", "src", "worker_runner.js");
  const sdkPySrc = path.join(repoRoot, "sdk", "python", "src");
  const existingPyPath = process.env.PYTHONPATH ?? "";

  const logFd = fs.openSync(logPath, "w");
  const proc = spawn(orbitdBin, [], {
    env: {
      ...process.env,
      ORBIT_BIND_ADDR: `127.0.0.1:${port}`,
      ORBIT_DATA_DIR: dataDir,
      ORBIT_MAX_CONCURRENCY: "4",
      ORBIT_NODE_BIN: process.execPath,
      ORBIT_TS_WORKER_RUNNER: tsRunner,
      ORBIT_TS_AGENT_ROOT: tmpDir,
      PYTHONPATH: existingPyPath ? `${tmpDir}${path.delimiter}${sdkPySrc}${path.delimiter}${existingPyPath}` : `${tmpDir}${path.delimiter}${sdkPySrc}`,
      OPENAI_API_KEY: "sk-must-not-reach-node-worker",
    },
    stdio: ["ignore", logFd, logFd],
  });

  try {
    const client = new OrbitClient({ baseUrl });
    const deadline = Date.now() + 15_000;
    while (true) {
      try {
        const h = await client.health();
        if (h.status === "ok") break;
      } catch {
        // Retry until daemon listens
      }
      assert.ok(Date.now() < deadline, `orbitd failed to start cleanly: ${fs.readFileSync(logPath, "utf8")}`);
      await new Promise((r) => setTimeout(r, 100));
    }

    const exp = new Date(Date.now() + 3600_000).toISOString();
    const stateCaps = [
      {
        grant_id: randomUUID(),
        capability: { kind: "state_read" as const, namespace: "workflow.*" },
        expires_at: exp,
      },
      {
        grant_id: randomUUID(),
        capability: { kind: "state_write" as const, namespace: "workflow.*" },
        expires_at: exp,
      },
    ];

    const crashAgentId = randomUUID();
    const tsProdAgentId = randomUUID();
    const tsConsAgentId = randomUUID();
    await client.registerAgent({
      agent_id: crashAgentId,
      version: "1.0.0",
      name: "ts-crash-recover",
      runtime: "node",
      entrypoint: `${tsAgentPath}#crashRecoverAgent`,
      capability_ceiling: [],
      default_budget: {},
      checkpoint_schema_version: 1,
    });
    await client.registerAgent({
      agent_id: tsProdAgentId,
      version: "1.0.0",
      name: "ts-dag-producer",
      runtime: "node",
      entrypoint: `${tsAgentPath}#tsDagProducer`,
      capability_ceiling: stateCaps,
      default_budget: {},
      checkpoint_schema_version: 1,
    });
    await client.registerAgent({
      agent_id: tsConsAgentId,
      version: "1.0.0",
      name: "ts-dag-consumer",
      runtime: "typescript",
      entrypoint: `${tsAgentPath}#tsDagConsumer`,
      capability_ceiling: stateCaps,
      default_budget: {},
      checkpoint_schema_version: 1,
    });

    // 1. Crash recovery test on Node/TS worker
    const markerFile = path.join(tmpDir, "step1.markers");
    const wfCrash = randomUUID();
    const tCrash = await client.submitTask({
      workflow_id: wfCrash,
      agent_id: crashAgentId,
      agent_version: "1.0.0",
      idempotency_key: "ts-crash-1",
      input: { markerFile },
    });
    const doneCrash = await waitCompleted(client, tCrash.task_id, 20_000, logPath);
    assert.equal(doneCrash.attempt_epoch, 2);
    assert.deepEqual(doneCrash.output, {
      step1: { prepared: true, marker: "ok" },
      step2: { done: true, epoch: 2 },
      finalEpoch: 2,
    });
    const markers = fs.readFileSync(markerFile, "utf8").trim().split(/\r?\n/);
    assert.equal(markers.length, 1, "step 'prepare' must execute only once across crash recovery");

    // 2. Multi-runtime / mixed-language DAG test
    const wfDag = randomUUID();
    const freshDagCaps = () => [
      {
        grant_id: randomUUID(),
        capability: { kind: "state_read" as const, namespace: "workflow.*" },
        expires_at: exp,
      },
      {
        grant_id: randomUUID(),
        capability: { kind: "state_write" as const, namespace: "workflow.*" },
        expires_at: exp,
      },
    ];

    const nodes = [
      {
        node_key: "ts_produce",
        agent_id: tsProdAgentId,
        agent_version: "1.0.0",
        input: { workflow_id: wfDag },
        depends_on: [],
        requested_capabilities: freshDagCaps(),
      },
      {
        node_key: "ts_consume_alias",
        agent_id: tsConsAgentId,
        agent_version: "1.0.0",
        input: { workflow_id: wfDag },
        depends_on: ["ts_produce"],
        requested_capabilities: freshDagCaps(),
      },
    ];

    if (process.env.ORBIT_PYTHON_BIN) {
      const pyConsAgentId = randomUUID();
      await client.registerAgent({
        agent_id: pyConsAgentId,
        version: "1.0.0",
        name: "py-dag-consumer",
        runtime: "python",
        entrypoint: "py_agents:py_dag_consumer",
        capability_ceiling: stateCaps,
        default_budget: {},
        checkpoint_schema_version: 1,
      });
      nodes.push({
        node_key: "py_consume",
        agent_id: pyConsAgentId,
        agent_version: "1.0.0",
        input: { workflow_id: wfDag },
        depends_on: ["ts_produce"],
        requested_capabilities: freshDagCaps(),
      });
    }

    const dagResp = await client.submitDag({
      workflow_id: wfDag,
      failure_policy: "fail_fast",
      nodes,
    });
    const tsDone = await waitCompleted(
      client,
      dagResp.task_ids_by_node.ts_consume_alias!,
      20_000,
      logPath,
    );
    assert.deepEqual(tsDone.output, { receivedFrom: "typescript", total: 42 });

    if (dagResp.task_ids_by_node.py_consume) {
      const pyDone = await waitCompleted(
        client,
        dagResp.task_ids_by_node.py_consume,
        20_000,
        logPath,
      );
      assert.deepEqual(pyDone.output, { consumer: "python", from: "typescript", answer: 42 });
    }
  } finally {
    proc.kill("SIGTERM");
    await new Promise<void>((resolve) => {
      proc.once("exit", () => resolve());
      setTimeout(() => {
        try {
          proc.kill("SIGKILL");
        } catch {
          // ignore
        }
        resolve();
      }, 3000);
    });
    fs.closeSync(logFd);
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
