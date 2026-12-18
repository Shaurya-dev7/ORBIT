"""Minimal 2-step Python agent demonstrating durable crash-recovery with ORBIT."""

from __future__ import annotations

import os
from typing import Any

from orbit_sdk import TaskContext


def run(ctx: TaskContext) -> dict[str, Any]:
    # Assert raw provider secrets never leak into Python worker processes
    leaked = [
        k for k in ("OPENAI_API_KEY", "ANTHROPIC_API_KEY", "GEMINI_API_KEY") if k in os.environ
    ]
    if leaked:
        raise RuntimeError(f"raw secret env vars leaked into worker: {leaked}")

    data = ctx.step(
        "fetch_data",
        lambda: {"records": [1, 2, 3], "fetched_at_epoch": ctx.attempt_epoch},
    )

    if ctx.input.get("simulate_crash_on_epoch_1") and ctx.attempt_epoch == 1:
        # Simulate hard SIGKILL/OOM crash right after step 1 committed
        os._exit(1)

    summary = ctx.step(
        "summarize",
        lambda: {"count": len(data["records"]), "sum": sum(data["records"])},
    )

    return {
        "data": data,
        "summary": summary,
        "attempt_epoch": ctx.attempt_epoch,
        "executed_steps_this_attempt": ctx.executed_steps,
    }


def run_llm_replay(ctx: TaskContext) -> dict[str, Any]:
    """2-step Python agent calling `ctx.llm` and crashing on epoch=1 to prove $0 LLM replay."""
    leaked = [
        k for k in ("OPENAI_API_KEY", "ANTHROPIC_API_KEY", "GEMINI_API_KEY") if k in os.environ
    ]
    if leaked:
        raise RuntimeError(f"raw secret env vars leaked into worker: {leaked}")

    resp = ctx.llm(
        "draft",
        "gpt-4o-mini",
        [{"role": "user", "content": "Summarize ORBIT"}],
        max_tokens=64,
    )

    if ctx.input.get("simulate_crash_on_epoch_1") and ctx.attempt_epoch == 1:
        os._exit(1)

    return {
        "llm_content": resp["choices"][0]["message"]["content"],
        "attempt_epoch": ctx.attempt_epoch,
    }
