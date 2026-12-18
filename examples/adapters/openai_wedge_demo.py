"""5-minute OpenAI gateway wedge demo (`OrbitOpenAIClient` + `/v1/chat/completions`).

Run inside an ORBIT Python worker (`ORBIT_GATEWAY_URL`, `X-Orbit-Task-Id`, etc. are
automatically injected by `orbitd` — zero raw provider API keys in the worker).
"""

from __future__ import annotations

from orbit_sdk import TaskContext
from orbit_sdk.adapters import OrbitOpenAIClient, orbit_openai_client_kwargs


def run_chat_loop(ctx: TaskContext) -> dict[str, object]:
    """Drop-in replacement for an existing OpenAI chat loop with automatic $0 replay."""
    # Option A: Zero-dependency drop-in OrbitOpenAIClient
    client = OrbitOpenAIClient(ctx, step_key_prefix="demo")
    first = client.chat.completions.create(
        model="gpt-4o-mini",
        messages=[{"role": "user", "content": "Summarize ORBIT's 6 invariants in 1 line."}],
        max_tokens=128,
    )
    second = client.chat.completions.create(
        model="gpt-4o-mini",
        messages=[
            {"role": "user", "content": "Now list 2 operational benefits."},
        ],
        max_tokens=128,
    )

    # Option B: Kwargs for upstream `openai.OpenAI(**orbit_openai_client_kwargs(ctx))`
    sdk_kwargs = orbit_openai_client_kwargs(ctx, step_key_prefix="demo")

    return {
        "turn_1": first.choices[0].message.content if first.choices else None,
        "turn_2": second.choices[0].message.content if second.choices else None,
        "turn_1_replayed": first.orbit_replayed,
        "openai_base_url": sdk_kwargs["base_url"],
    }
