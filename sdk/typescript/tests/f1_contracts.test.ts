import test from "node:test";
import assert from "node:assert/strict";
import { OrbitClient } from "../src/client.js";

test("F1 workspaces, receipts, recovery, and honest replay helpers", async () => {
  const seen: string[] = [];
  const origFetch = globalThis.fetch;
  globalThis.fetch = (async (url: string | URL, init?: RequestInit) => {
    const u = String(url);
    const method = init?.method ?? "GET";
    seen.push(`${method} ${new URL(u).pathname}`);

    if (u.endsWith("/v1/workspaces") && method === "GET") {
      return new Response(
        JSON.stringify({
          workspaces: [
            {
              workspace_id: "ws-1",
              name: "repo",
              root_path: "/repo",
              enforcement_policy: "allow_dev_fallback",
            },
          ],
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (u.endsWith("/v1/workspaces/ws-1/leases")) {
      return new Response(
        JSON.stringify({
          leases: [
            {
              resource_key: "workspace:ws-1:src/a.rs",
              holder_task_id: "t-1",
              attempt_epoch: 1,
              expires_at: "2099-01-01T00:00:00Z",
            },
          ],
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (u.endsWith("/v1/receipts/rcpt-1/verify")) {
      return new Response(
        JSON.stringify({
          receipt_id: "rcpt-1",
          result: {
            valid: true,
            status: "verified",
            detail: "ok",
            signer_kid: "kid-1",
            signer_trust_tier: "isolated_process",
          },
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (u.endsWith("/v1/workspaces/ws-1/recover/preview")) {
      return new Response(
        JSON.stringify({
          preview: {
            target_task_id: "t-1",
            workspace_id: "ws-1",
            scope: "local_workspace_only",
            status: "partial_local_only",
            file_actions: [],
            saga_compensations: [],
            irreversible_effects: [{ effect_id: "eff-1", status: "OUTCOME_UNKNOWN" }],
          },
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (u.endsWith("/v1/workspaces/ws-1/recover/revert")) {
      return new Response(
        JSON.stringify({
          recovery_id: "rec-1",
          workspace_id: "ws-1",
          target_task_id: "t-1",
          status: "partial_local_only",
          reverted_files: [],
          skipped_dependency_conflicts: [],
          compensated_sagas: [],
          untouched_irreversible_effects: [{ effect_id: "eff-1" }],
          badges: ["IRREVERSIBLE_EXTERNAL"],
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (u.endsWith("/v1/tasks/t-1/replay/honest")) {
      return new Response(
        JSON.stringify({
          mode: "forensic_inspect",
          source_task_id: "t-1",
          replayed_steps: ["s1"],
          skipped_committed_effects: [],
          zero_external_io: true,
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    return new Response(JSON.stringify({ ok: true }), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  }) as typeof fetch;

  try {
    const client = new OrbitClient({ baseUrl: "http://orbit.test" });
    const ws = await client.listWorkspaces();
    assert.equal(ws.workspaces[0]?.workspace_id, "ws-1");

    const leases = await client.listWorkspaceLeases("ws-1");
    assert.equal(leases.leases[0]?.holder_task_id, "t-1");

    const ver = await client.verifyReceipt("rcpt-1");
    assert.equal(ver.result.valid, true);

    const prev = await client.previewRecovery("ws-1", {
      target_task_id: "t-1",
      scope: "local_workspace_only",
      acknowledge_irreversible_effects: true,
    });
    assert.equal(prev.preview.irreversible_effects.length, 1);

    const exe = await client.executeRecovery("ws-1", {
      target_task_id: "t-1",
      scope: "local_workspace_only",
      acknowledge_irreversible_effects: true,
    });
    assert.ok(exe.badges.includes("IRREVERSIBLE_EXTERNAL"));

    const rep = await client.honestReplay("t-1", { mode: "forensic_inspect" });
    assert.equal(rep.zero_external_io, true);

    await client.listActionOutcomeEvidence("t-1");
    assert.ok(seen.includes("GET /v1/evidence/action-outcomes"));
    await client.quarantineTask("t-1", "tamper");
    await client.clearTaskQuarantine("t-1");
    assert.ok(seen.includes("POST /v1/tasks/t-1/quarantine"));
    assert.ok(seen.includes("POST /v1/tasks/t-1/quarantine/clear"));
  } finally {
    globalThis.fetch = origFetch;
  }
});
