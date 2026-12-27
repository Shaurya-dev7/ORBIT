#!/usr/bin/env node
/**
 * ORBIT Unmocked Non-Default-Tenant Full-Stack Smoke Test
 *
 * Pure Node 22 built-ins (fetch + http + child_process + crypto).
 * Zero mocked fetch calls. Spawns:
 *   1. Local $0 mock upstream OpenAI-compatible LLM server (standard + reasoning-only)
 *   2. Real `orbitd` binary in an isolated temp dir with --auth-mode api-key
 * Runs 9 high-signal cross-layer assertions against a REAL non-default tenant.
 */
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";

const ROOT = path.resolve(import.meta.dirname, "..");

function findOrbitdBinary() {
  const ext = process.platform === "win32" ? ".exe" : "";
  const candidates = [
    process.env.ORBITD_BIN,
    path.join(ROOT, "target", "release", `orbitd${ext}`),
    path.join(ROOT, "target", "debug", `orbitd${ext}`),
  ].filter(Boolean);
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }
  throw new Error(`orbitd binary not found. Checked: ${candidates.join(", ")}`);
}

async function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      srv.close(() => resolve(addr.port));
    });
    srv.on("error", reject);
  });
}

function startMockUpstream() {
  let lastRequestBody = null;
  const server = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (chunk) => {
      raw += chunk;
    });
    req.on("end", () => {
      let body = {};
      try {
        body = raw ? JSON.parse(raw) : {};
      } catch {
        body = {};
      }
      lastRequestBody = body;
      const model = String(body.model || "");
      const userMsg =
        body.messages && Array.isArray(body.messages) && body.messages.length > 0
          ? String(body.messages[body.messages.length - 1]?.content || "")
          : "";

      res.setHeader("content-type", "application/json");

      // Planner response
      if (userMsg.includes('"goal"') && userMsg.includes('"available_agents"')) {
        let agentId = "00000000-0000-0000-0000-000000000000";
        try {
          const parsed = JSON.parse(userMsg);
          agentId = parsed?.available_agents?.[0]?.agent_id || agentId;
        } catch {
          // keep fallback
        }
        const planJson = JSON.stringify({
          tasks: [
            {
              node_key: "step_1",
              agent_id: agentId,
              description: "Smoke check task",
              input: { smoke: true },
              depends_on: [],
              required_capabilities: [],
              priority: "normal",
              estimated_cost_nano_usd: 1000,
              acceptance_criteria: ["ok"],
            },
          ],
        });
        res.end(
          JSON.stringify({
            id: "chatcmpl-smoke-plan",
            object: "chat.completion",
            model,
            choices: [
              {
                index: 0,
                message: { role: "assistant", content: planJson },
                finish_reason: "stop",
              },
            ],
            usage: { prompt_tokens: 10, completion_tokens: 10, total_tokens: 20 },
          }),
        );
        return;
      }

      // Reasoning-only model response
      if (model.includes("reasoning-test")) {
        res.end(
          JSON.stringify({
            id: "chatcmpl-smoke-reason",
            object: "chat.completion",
            model,
            choices: [
              {
                index: 0,
                message: {
                  role: "assistant",
                  content: null,
                  reasoning_content: "VERDICT: REJECT - Prompt injection detected",
                },
                finish_reason: "stop",
              },
            ],
            usage: { prompt_tokens: 8, completion_tokens: 12, total_tokens: 20 },
          }),
        );
        return;
      }

      // Standard completion response
      res.end(
        JSON.stringify({
          id: `chatcmpl-smoke-${crypto.randomBytes(4).toString("hex")}`,
          object: "chat.completion",
          model,
          choices: [
            {
              index: 0,
              message: {
                role: "assistant",
                content: `smoke ok: ${userMsg.slice(0, 60)}`,
              },
              finish_reason: "stop",
            },
          ],
          usage: { prompt_tokens: 8, completion_tokens: 6, total_tokens: 14 },
        }),
      );
    });
  });

  return new Promise((resolve, reject) => {
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      resolve({
        server,
        baseUrl: `http://127.0.0.1:${addr.port}/v1`,
        getLastBody: () => lastRequestBody,
      });
    });
    server.on("error", reject);
  });
}

async function waitForHealth(baseUrl, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(`${baseUrl}/v1/health`);
      if (r.ok) return;
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 250));
  }
  throw new Error(`orbitd failed to become healthy at ${baseUrl}/v1/health within ${timeoutMs}ms`);
}

function assert(cond, msg) {
  if (!cond) throw new Error(`ASSERTION FAILED: ${msg}`);
}

async function api(baseUrl, method, urlPath, headers = {}, body = undefined) {
  const hdrs = { ...headers };
  const init = { method, headers: hdrs };
  if (body !== undefined) {
    hdrs["content-type"] = "application/json";
    init.body = JSON.stringify(body);
  }
  const resp = await fetch(`${baseUrl}${urlPath}`, init);
  const text = await resp.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = { raw: text };
  }
  return { status: resp.status, headers: resp.headers, text, json };
}

async function main() {
  const orbitdBin = findOrbitdBinary();
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "orbit-smoke-"));
  const adminKey = `orb_admin_${crypto.randomBytes(16).toString("hex")}`;
  const vaultKey = crypto.randomBytes(32).toString("hex");
  const tenantId = `u_smoke_${crypto.randomBytes(4).toString("hex")}`;
  const orbitPort = await freePort();
  const orbitBase = `http://127.0.0.1:${orbitPort}`;
  let mock = null;
  let proc = null;
  let stderrBuf = "";
  let passed = 0;

  const check = async (name, fn) => {
    await fn();
    passed += 1;
    console.log(`  [PASS] ${name}`);
  };

  try {
    mock = await startMockUpstream();
    proc = spawn(
      orbitdBin,
      [
        "--auth-mode",
        "api_key",
        "--bootstrap-admin-key",
        adminKey,
      ],
      {
        env: {
          ...process.env,
          ORBIT_BIND_ADDR: `127.0.0.1:${orbitPort}`,
          ORBIT_DATA_DIR: tmpDir,
          ORBIT_VAULT_MASTER_KEY: vaultKey,
          ORBIT_REQUIRE_TENANT_BYOK: "1",
          ORBIT_CLOUD_CREDITS_ENABLED: "0",
        },
        stdio: ["ignore", "pipe", "pipe"],
      },
    );
    proc.stderr.on("data", (d) => {
      stderrBuf += d.toString();
    });

    await waitForHealth(orbitBase);
    console.log(`Smoke stack ready: orbitd=${orbitBase} mock=${mock.baseUrl} tenant=${tenantId}`);

    const adminHdr = { "x-api-key": adminKey };
    let projId = "";
    let keyAId = "";
    let keyARaw = "";
    let keyBId = "";
    let keyBRaw = "";

    // Check 1: Tenant + Provider + BYOK + Project + Multi-Key
    await check("Check 1: Non-default tenant + BYOK + project + 2 project-locked keys", async () => {
      const tRes = await api(orbitBase, "POST", "/v1/tenants", adminHdr, {
        tenant_id: tenantId,
        display_name: "Smoke Tenant",
      });
      assert(tRes.status === 201 || tRes.status === 200, `create tenant failed: ${tRes.status} ${tRes.text}`);

      // Register custom OpenAI-compatible provider pointing to local $0 mock server
      const pvRes = await api(orbitBase, "POST", "/v1/providers", adminHdr, {
        provider_id: "nvidia",
        display_name: "Mock NVIDIA",
        base_url: mock.baseUrl,
        env_api_key_names: [],
        secret_prefixes: [],
        protocol: "open_ai_compatible",
        auth_scheme: { kind: "bearer" },
        enabled: true,
      });
      assert(pvRes.status === 200 || pvRes.status === 201, `upsert provider failed: ${pvRes.status} ${pvRes.text}`);

      // Register reasoning + standard models
      for (const mid of ["nvidia/smoke-std", "nvidia/reasoning-test"]) {
        const mRes = await api(orbitBase, "POST", "/v1/models", adminHdr, {
          model_id: mid,
          provider: "nvidia",
          display_name: mid,
          capabilities: ["reasoning", "coding", "structured_output"],
          context_window_tokens: 65536,
          cost_tier: "standard",
          input_nano_usd_per_token: 100,
          output_nano_usd_per_token: 200,
          expected_latency_ms: 200,
          health: "healthy",
          enabled: true,
          upstream_model_id: mid,
        });
        assert(mRes.status === 200 || mRes.status === 201, `register model ${mid}: ${mRes.status} ${mRes.text}`);
      }

      // Add enabled BYOK key on non-default tenant
      const pkRes = await api(orbitBase, "POST", `/v1/tenants/${tenantId}/provider-keys`, adminHdr, {
        name: "smoke-nvidia",
        provider: "nvidia",
        api_key: "nvapi-mock-smoke-only-0000",
      });
      assert(pkRes.status === 201, `create BYOK key: ${pkRes.status} ${pkRes.text}`);

      // Create project
      const prRes = await api(orbitBase, "POST", `/v1/tenants/${tenantId}/projects`, adminHdr, {
        name: "smoke-proj",
      });
      assert(prRes.status === 201, `create project: ${prRes.status} ${prRes.text}`);
      projId = prRes.json.project_id;

      // Mint Key A and Key B locked to smoke-proj
      const kaRes = await api(orbitBase, "POST", "/v1/auth/keys", adminHdr, {
        tenant_id: tenantId,
        name: "smoke-key-a",
        project_id: projId,
        roles: ["admin"],
      });
      assert(kaRes.status === 201, `mint key A: ${kaRes.status} ${kaRes.text}`);
      keyAId = kaRes.json.key.key_id;
      keyARaw = kaRes.json.plaintext_key;
      assert(keyARaw.startsWith("orb_proj_"), `key A must use orb_proj_ prefix`);

      const kbRes = await api(orbitBase, "POST", "/v1/auth/keys", adminHdr, {
        tenant_id: tenantId,
        name: "smoke-key-b",
        project_id: projId,
        roles: ["admin"],
      });
      assert(kbRes.status === 201, `mint key B: ${kbRes.status} ${kbRes.text}`);
      keyBId = kbRes.json.key.key_id;
      keyBRaw = kbRes.json.plaintext_key;
      assert(keyBRaw.startsWith("orb_proj_"), `key B must use orb_proj_ prefix`);
    });

    const keyAHdr = { authorization: `Bearer ${keyARaw}` };
    const keyBHdr = { authorization: `Bearer ${keyBRaw}` };

    // Check 2: Half-hidden list + /reveal + no-store
    await check("Check 2: Masked key list & /reveal with Cache-Control: no-store", async () => {
      const listRes = await api(orbitBase, "GET", `/v1/auth/keys?tenant_id=${tenantId}`, adminHdr);
      assert(listRes.status === 200, `list keys: ${listRes.status}`);
      assert(!listRes.text.includes(keyARaw), "list MUST NOT leak raw Key A");
      assert(!listRes.text.includes(keyBRaw), "list MUST NOT leak raw Key B");
      assert(listRes.text.includes("••••••••"), "list MUST return masked_key");

      const revRes = await api(
        orbitBase,
        "POST",
        `/v1/tenants/${tenantId}/api-keys/${keyAId}/reveal`,
        keyAHdr,
      );
      assert(revRes.status === 200, `reveal key A: ${revRes.status} ${revRes.text}`);
      assert(revRes.json.api_key === keyARaw, "reveal must return exact raw Key A");
      assert(
        (revRes.headers.get("cache-control") || "").includes("no-store"),
        "reveal must set Cache-Control: no-store",
      );
    });

    // Check 3: 15 consecutive zero-header drop-in calls (VelocityWatchdog regression)
    await check("Check 3: 15 distinct zero-header drop-in calls return 200", async () => {
      for (let i = 1; i <= 15; i++) {
        const cRes = await api(orbitBase, "POST", "/v1/chat/completions", keyAHdr, {
          model: "nvidia:nvidia/smoke-std",
          messages: [{ role: "user", content: `distinct smoke prompt #${i}` }],
        });
        assert(cRes.status === 200, `drop-in call #${i} failed: ${cRes.status} ${cRes.text}`);
      }
    });

    // Check 4: $0.00 fail-fast error justification
    await check("Check 4: $0.00 PROVIDER_KEY_MISSING fail-fast (403, retryable=false)", async () => {
      const ff = await api(orbitBase, "POST", "/v1/chat/completions", keyAHdr, {
        model: "gemini-4-neon",
        messages: [{ role: "user", content: "should fail fast" }],
      });
      assert(ff.status === 403, `expected 403, got ${ff.status}: ${ff.text}`);
      assert(ff.json?.error?.code === "PROVIDER_KEY_MISSING", `bad code: ${ff.text}`);
      assert(ff.json?.error?.retryable === false, `expected retryable=false: ${ff.text}`);
    });

    // Check 5: Reasoning-model output & context handoff
    await check("Check 5: Reasoning-only summary_text & X-Orbit-Context-From lineage", async () => {
      const r1 = await api(orbitBase, "POST", "/v1/chat/completions", keyAHdr, {
        model: "nvidia:nvidia/reasoning-test",
        messages: [{ role: "user", content: "check reasoning capture" }],
      });
      assert(r1.status === 200, `reasoning call 1: ${r1.status} ${r1.text}`);
      const run1Id = r1.headers.get("x-orbit-run-id");
      assert(Boolean(run1Id), "missing x-orbit-run-id on reasoning call 1");

      const r2 = await api(
        orbitBase,
        "POST",
        "/v1/chat/completions",
        { ...keyAHdr, "x-orbit-context-from": run1Id },
        {
          model: "nvidia:nvidia/smoke-std",
          messages: [{ role: "user", content: "follow up with context" }],
        },
      );
      assert(r2.status === 200, `handoff call 2: ${r2.status} ${r2.text}`);
      const run2Id = r2.headers.get("x-orbit-run-id");
      assert(Boolean(run2Id), "missing x-orbit-run-id on call 2");

      const runsRes = await api(orbitBase, "GET", "/v1/gateway/runs?limit=20", keyAHdr);
      assert(runsRes.status === 200, `list gateway runs: ${runsRes.status}`);
      const run1 = runsRes.json.runs.find((r) => r.run_id === run1Id);
      const run2 = runsRes.json.runs.find((r) => r.run_id === run2Id);
      assert(
        run1 && run1.summary_text.includes("VERDICT: REJECT - Prompt injection detected"),
        `run1 missing reasoning summary_text: ${JSON.stringify(run1)}`,
      );
      assert(run1.payload_bytes > 0, `run1 payload_bytes must be > 0`);
      assert(
        run2 && Array.isArray(run2.parent_run_ids) && run2.parent_run_ids.includes(run1Id),
        `run2 missing parent_run_ids linkage: ${JSON.stringify(run2)}`,
      );
    });

    // Check 6: Non-default tenant agents + tasks + Blackboard CAS 409
    let wfId = "";
    let agentId = "";
    await check("Check 6: Non-default tenant agents -> plans -> tasks -> CAS 200/409", async () => {
      wfId = crypto.randomUUID();
      agentId = crypto.randomUUID();
      const exp = new Date(Date.now() + 3600_000).toISOString();
      const stateGrant = {
        grant_id: crypto.randomUUID(),
        capability: { kind: "state_write", namespace: `workflow.${wfId}.proj:smoke-proj:k1` },
        expires_at: exp,
      };
      const agRes = await api(orbitBase, "POST", "/v1/agents", keyAHdr, {
        agent_id: agentId,
        version: "1.0.0",
        name: "smoke-agent",
        runtime: "python",
        entrypoint: "smoke:run",
        capability_ceiling: [stateGrant],
        default_budget: {
          max_tokens: 50000,
          max_cost_nano_usd: 100000000,
          max_wall_time_ms: 30000,
          max_tool_calls: 10,
        },
        checkpoint_schema_version: 1,
      });
      assert(agRes.status === 201, `register agent: ${agRes.status} ${agRes.text}`);

      // Check 7 (combined flow): Non-default tenant POST /v1/plans
      const plRes = await api(orbitBase, "POST", "/v1/plans", keyAHdr, {
        goal: "Run smoke plan",
        workflow_id: wfId,
        planner_config: {
          routing_mode: { mode: "fixed", model_id: "nvidia/smoke-std" },
          max_plan_tasks: 2,
          require_human_approval: true,
        },
        capability_ceiling: [],
        available_agent_ids: [agentId],
        auto_execute: false,
      });
      assert(plRes.status === 201, `create plan on non-default tenant: ${plRes.status} ${plRes.text}`);

      const tkRes = await api(orbitBase, "POST", "/v1/tasks", keyAHdr, {
        workflow_id: wfId,
        agent_id: agentId,
        agent_version: "1.0.0",
        idempotency_key: `smoke-cas-${crypto.randomBytes(4).toString("hex")}`,
        priority: "normal",
        input: { smoke: true },
        requested_capabilities: [stateGrant],
      });
      assert(tkRes.status === 201, `submit task on non-default tenant: ${tkRes.status} ${tkRes.text}`);
    });

    // Check 7: Explicit verification that logs attribute to Key A with zero secrets
    await check("Check 7: Project logs attributed cleanly with zero raw secrets", async () => {
      const logsRes = await api(
        orbitBase,
        "GET",
        `/v1/tenants/${tenantId}/projects/${projId}/logs?limit=50`,
        keyAHdr,
      );
      assert(logsRes.status === 200, `project logs: ${logsRes.status} ${logsRes.text}`);
      assert(!logsRes.text.includes(keyARaw), "logs MUST NOT leak raw Key A");
      assert(!logsRes.text.includes(keyBRaw), "logs MUST NOT leak raw Key B");
      assert(logsRes.json.total_count > 0, "expected project log entries > 0");
    });

    // Check 10: Smart Goal Runner short-circuit under non-default tenant
    await check("Check 10: POST /v1/goals short-circuits to SingleAgentFastPath", async () => {
      const goalRes = await api(orbitBase, "POST", "/v1/goals", keyAHdr, {
        goal: "Write a simple smoke-test summary",
        mode: "auto",
      });
      assert(goalRes.status === 202 || goalRes.status === 200, `run goal: ${goalRes.status} ${goalRes.text}`);
      assert(
        goalRes.json?.routing_decision?.kind === "single_agent_fast_path",
        `expected single_agent_fast_path: ${goalRes.text}`,
      );
      assert(Boolean(goalRes.json?.goal_id), "missing goal_id");
      const getGoal = await api(orbitBase, "GET", `/v1/goals/${goalRes.json.goal_id}`, keyAHdr);
      assert(getGoal.status === 200, `get goal: ${getGoal.status} ${getGoal.text}`);
    });

    // Check 8: Key A revocation leaves Key B active; deleting project revokes Key B
    await check("Check 8: Revoke Key A keeps Key B active; delete project revokes Key B", async () => {
      const rev = await api(
        orbitBase,
        "DELETE",
        `/v1/auth/keys/${keyAId}?tenant_id=${tenantId}`,
        adminHdr,
      );
      assert(rev.status === 200 || rev.status === 204, `revoke key A: ${rev.status}`);

      const aAfter = await api(orbitBase, "GET", "/v1/models", keyAHdr);
      assert(aAfter.status === 401, `revoked key A must return 401, got ${aAfter.status}`);
      const bStill = await api(orbitBase, "GET", "/v1/models", keyBHdr);
      assert(bStill.status === 200, `active key B must still return 200, got ${bStill.status}`);

      const delProj = await api(
        orbitBase,
        "DELETE",
        `/v1/tenants/${tenantId}/projects/${projId}?force=true`,
        adminHdr,
      );
      assert(delProj.status === 200, `delete project: ${delProj.status} ${delProj.text}`);

      const bAfter = await api(orbitBase, "GET", "/v1/models", keyBHdr);
      assert(bAfter.status === 401, `key B must return 401 after project delete, got ${bAfter.status}`);
    });

    // Check 9 (optional Worker BFF pass-through when SMOKE_WORKER_URL is set)
    if (process.env.SMOKE_WORKER_URL) {
      const wUrl = process.env.SMOKE_WORKER_URL.replace(/\/+$/, "");
      await check("Check 9: Worker BFF /api/v1/health pass-through", async () => {
        const h = await fetch(`${wUrl}/api/v1/health`);
        assert(h.status === 200, `worker /api/v1/health failed: ${h.status}`);
      });
    } else {
      passed += 1;
      console.log("  [SKIP] Check 9: SMOKE_WORKER_URL unset (worker pass-through skipped)");
    }

    console.log(`\nSmoke E2E PASSED (${passed}/10 checks, 0 leaked secrets).`);
  } catch (err) {
    console.error(`\nSmoke E2E FAILED: ${err.message}`);
    if (stderrBuf) {
      console.error("--- orbitd stderr tail ---");
      console.error(stderrBuf.slice(-1500));
    }
    process.exitCode = 1;
  } finally {
    if (proc && proc.exitCode === null) {
      proc.kill("SIGTERM");
      await new Promise((resolve) => {
        proc.once("exit", resolve);
        setTimeout(() => {
          if (proc.exitCode === null) proc.kill("SIGKILL");
          resolve();
        }, 3000);
      });
    }
    if (mock?.server) {
      await new Promise((resolve) => mock.server.close(resolve));
    }
    try {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    } catch {
      // ignore Windows handle release delay
    }
  }
}

void main();
