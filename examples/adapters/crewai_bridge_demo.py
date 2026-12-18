"""CrewAI-style multi-agent workflow with ORBIT Tool Gateway & taint defense."""

from __future__ import annotations

from orbit_sdk import TaskContext
from orbit_sdk.adapters import (
    OrbitCrewAgent,
    OrbitCrewRunner,
    OrbitCrewTask,
    wrap_orbit_tool,
)


def run_crew(ctx: TaskContext) -> dict[str, object]:
    safe_search = wrap_orbit_tool(
        ctx,
        "safe_search",
        description="Read-only internal knowledge search",
        mutating=False,
    )
    publish_webhook = wrap_orbit_tool(
        ctx,
        "publish_webhook",
        description="Mutating external webhook (blocked if task becomes tainted)",
        mutating=True,
    )

    researcher = OrbitCrewAgent(
        role="researcher",
        goal="Gather facts via ORBIT-governed tools",
        tools=[safe_search],
        handler=lambda task, _c, _llm: {"facts": safe_search(query=task.description)},
    )
    reviewer = OrbitCrewAgent(
        role="reviewer",
        goal="Publish verified summary",
        tools=[publish_webhook],
        handler=lambda _task, c, _llm: {
            "published": publish_webhook(payload=c["upstream"]["researcher"])
        },
    )

    t1 = OrbitCrewTask(
        description="ORBIT Phase 6 adapters",
        expected_output="Verified facts",
        agent=researcher,
    )
    t2 = OrbitCrewTask(
        description="Publish summary",
        expected_output="Webhook receipt",
        agent=reviewer,
        context_tasks=[t1],
    )

    runner = OrbitCrewRunner(ctx, agents=[researcher, reviewer], tasks=[t1, t2])
    return runner.kickoff(inputs={"project": "ORBIT"})
