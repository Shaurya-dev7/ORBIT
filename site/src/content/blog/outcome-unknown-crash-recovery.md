---
title: "Why 'Exactly-Once' AI Agents Are a Lie (And How OUTCOME_UNKNOWN Stops Double-Charging)"
seoTitle: "Why 'Exactly-Once' AI Agents Are a Lie — ORBIT"
description: "How ORBIT's Rust kernel uses INV-01 Durable-First persistence, monotonic attempt_epoch fencing, and OUTCOME_UNKNOWN side-effect states to stop duplicate mutations."
pubDate: "2026-12-23"
author: "ORBIT Engineering"
tags: ["rust", "reliability", "crash-recovery", "ai-agents"]
readingTime: "6 min read"
summary: "When a worker crashes with SIGKILL after calling an external payment or email API and before recording HTTP 200, blind retries double-charge users. Here is how ORBIT models the two-generals problem honestly."
---

Every distributed systems engineer eventually hits the Two-Generals problem. In AI agent orchestration, it happens the moment an agent calls a real external API—charging a card, issuing a refund, sending an email, or mutating a production database—and the worker process receives `SIGKILL` (OOM kill, spot preemption, or node crash) **after** the remote server received the request but **before** the agent could persist the HTTP 200 response.

Most Python and TypeScript agent frameworks treat this with a naive `retry=3` decorator. That is how an agent double-charges a customer or sends the same outreach email twice.

## Why Universal "Exactly-Once" Is Impossible

Unless the remote third-party API supports strict idempotency keys *and* you have a durable record of whether your request ever reached it, no orchestrator on earth can magically guarantee universal exactly-once external side effects.

Instead of lying about "exactly-once," ORBIT makes the uncertainty explicit inside its Rust execution kernel (`orbitd`) using three invariants:

1. **INV-01 (Durable-First):** Every legal task transition, checkpoint, and `IN_FLIGHT` effect record is durably persisted to SQLite WAL / PostgreSQL before acknowledgment.
2. **INV-02 (Monotonic `attempt_epoch` Fencing):** Every task dispatch increments a monotonic `attempt_epoch`. If a stalled zombie worker wakes up later and tries to commit with `epoch < current_epoch`, `orbitd` rejects it with `409 STALE_EPOCH`.
3. **INV-05 (No Blind Retry on `OUTCOME_UNKNOWN`):** ORBIT's Side-Effect Ledger models 5 explicit states: `Pending -> InFlight -> Succeeded | FailedSafe | OutcomeUnknown`.

## How `ctx.step` + `ctx.effect` Work Together

Inside ORBIT, pure reasoning/LLM steps (`ctx.step`) are cached by deterministic step key so recovery replays them at **$0.00** upstream LLM cost. External mutations (`ctx.effect`) are bracketed by a durable `IN_FLIGHT` journal write before the network call leaves the worker:

```python
from orbit_sdk import TaskContext

def process_refund(ctx: TaskContext, order_id: str, amount_cents: int):
    # Checkpointed reasoning step ($0.00 on recorded replay)
    decision = ctx.step("evaluate_refund", lambda: evaluate_policy(order_id))
    if not decision["approved"]:
        return {"status": "denied"}

    # External mutation guarded by INV-05 Side-Effect Ledger
    receipt = ctx.effect(
        idempotency_key=f"refund:{order_id}",
        fn=lambda: payment_gateway.refund(order_id, amount_cents),
    )
    return {"status": "refunded", "receipt": receipt}
```

If `SIGKILL` hits `payment_gateway.refund(...)` mid-flight, ORBIT does **not** blindly re-run `process_refund`. On restart, `orbitd` sees an `IN_FLIGHT` effect from a dead `attempt_epoch`, transitions the effect to `OUTCOME_UNKNOWN`, and pauses the task (`PAUSED`). Any automated retry attempt is rejected with `409 BLIND_RETRY_FORBIDDEN`.

## Reconciling `OUTCOME_UNKNOWN` Safely

Once paused, an operator or automated provider reconciler checks the remote payment ledger and resolves the effect explicitly:

```bash
# After verifying the refund succeeded on Stripe/Razorpay:
orbit approve <EFFECT_ID> --resolution succeeded
```

In our out-of-band `pass^3` Production Gauntlet (`120/120` seeded SIGKILL chaos scenarios), ORBIT produced **0 duplicate side-effect receipts** compared to **2 duplicate receipts** in the unmanaged Python baseline, while maintaining **$0.00 budget overshoot**.

## Honest Boundaries

ORBIT guarantees **deterministic runtime control and recorded-input replay** (`orbit replay --mode recorded`), never bit-identical fresh upstream LLM outputs or magic exactly-once semantics on non-idempotent third-party APIs. Making uncertainty explicit (`OUTCOME_UNKNOWN`) is what keeps production systems safe.
