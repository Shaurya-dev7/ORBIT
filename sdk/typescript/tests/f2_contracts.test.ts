import test from "node:test";
import assert from "node:assert/strict";
import http from "node:http";
import { OrbitClient } from "../src/client.js";

test("F2 worker cards, gatekeeper, earned autonomy, and schedule contracts", async () => {
  const seen: string[] = [];
  const server = http.createServer((req, res) => {
    const key = `${req.method} ${req.url}`;
    seen.push(key);
    res.setHeader("content-type", "application/json");
    if (key === "GET /v1/worker-cards") {
      res.end(JSON.stringify({ worker_cards: [{ card_id: "wc-1" }] }));
      return;
    }
    if (key === "GET /v1/worker-cards/wc-1/autonomy") {
      res.end(JSON.stringify({ stage: "stage_a_baseline", by_risk: [] }));
      return;
    }
    if (key === "POST /v1/gatekeeper/evaluate") {
      res.end(JSON.stringify({ verdict: { decision: "approved" }, release_token: "orb_rel_1" }));
      return;
    }
    if (key === "GET /v1/schedules") {
      res.end(JSON.stringify({ schedules: [{ schedule_id: "sc-1" }] }));
      return;
    }
    if (key === "POST /v1/schedules/sc-1/trigger") {
      res.end(JSON.stringify({ dispatched: true, audit_probe: false }));
      return;
    }
    res.statusCode = 404;
    res.end(JSON.stringify({ code: "NOT_FOUND", message: key, retryable: false }));
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const addr = server.address() as { port: number };
  const client = new OrbitClient({ baseUrl: `http://127.0.0.1:${addr.port}` });
  try {
    const cards = await client.listWorkerCards();
    assert.equal((cards.worker_cards as Array<{ card_id: string }>)[0]?.card_id, "wc-1");
    const auto = await client.getCardAutonomy("wc-1");
    assert.equal(auto.stage, "stage_a_baseline");
    const gk = await client.evaluateGatekeeper({});
    assert.equal(gk.release_token, "orb_rel_1");
    const sch = await client.listCardSchedules();
    assert.equal((sch.schedules as Array<{ schedule_id: string }>)[0]?.schedule_id, "sc-1");
    const tr = await client.triggerCardSchedule("sc-1");
    assert.equal(tr.dispatched, true);
    assert.equal(seen.length, 5);
  } finally {
    server.close();
  }
});
