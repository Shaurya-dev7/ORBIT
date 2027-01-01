import assert from "node:assert/strict";
import { test } from "node:test";
import {
  OrbitApp,
  ProvenancePolicyViolationError,
  ToolDescriptionPoisonedError,
  errorFromApi,
} from "../src/index.js";

test("OrbitApp durable step replays cached output on crash resume", async () => {
  const app = new OrbitApp();
  let step1Calls = 0;
  let step2Calls = 0;
  let shouldCrash = true;

  const step1 = app.step("fetch_doc", async (topic: string) => {
    step1Calls += 1;
    return { topic, content: "cached-body" };
  });

  const step2 = app.step("summarize", async (doc: { topic: string; content: string }) => {
    step2Calls += 1;
    if (shouldCrash) {
      shouldCrash = false;
      throw new Error("simulated crash before step 2 commit");
    }
    return `summary:${doc.topic}:${doc.content}`;
  });

  const agent = app.agent({ name: "researcher" }, async (topic: string) => {
    const doc = await step1(topic);
    return await step2(doc);
  });

  await assert.rejects(() => agent.runWithTask("task-123", 1, "rust"), /simulated crash/);
  assert.equal(step1Calls, 1);
  assert.equal(step2Calls, 1);

  // Resume with same taskId -> step1 MUST NOT re-execute.
  const out = await agent.runWithTask("task-123", 2, "rust");
  assert.equal(out, "summary:rust:cached-body");
  assert.equal(step1Calls, 1);
  assert.equal(step2Calls, 2);
});

test("OrbitApp effect invokes reconcile hook when previous attempt was inflight", async () => {
  const app = new OrbitApp();
  let reconciled = false;

  const agent = app.agent({ name: "payer" }, async () => {
    return await app.effect(
      "charge-1",
      async () => {
        throw new Error("network timeout after send");
      },
      {
        reconcile: async (effectKey) => {
          reconciled = true;
          return { effectKey, status: "settled_from_provider" };
        },
      },
    );
  });

  await assert.rejects(() => agent.runWithTask("task-eff", 1), /network timeout/);
  const res = await agent.runWithTask("task-eff", 2);
  assert.equal(reconciled, true);
  assert.deepEqual(res, { effectKey: "charge-1", status: "settled_from_provider" });
});

test("P2.1 error codes map to typed SDK error classes", () => {
  const poisoned = errorFromApi({
    code: "TOOL_DESCRIPTION_POISONED",
    message: "Tool quarantined",
    retryable: false,
  });
  assert.ok(poisoned instanceof ToolDescriptionPoisonedError);

  const prov = errorFromApi({
    code: "PROVENANCE_POLICY_VIOLATION",
    message: "Blocked tainted argument",
    retryable: false,
  });
  assert.ok(prov instanceof ProvenancePolicyViolationError);
});
