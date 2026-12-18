"""Durable LangGraph-style workflow backed by ORBIT CAS Blackboard & `ctx.step`."""

from __future__ import annotations

from orbit_sdk import TaskContext
from orbit_sdk.adapters import (
    OrbitLangGraphCheckpointer,
    OrbitLangGraphRunner,
    OrbitOpenAIClient,
    OrbitStateGraph,
    orbit_langgraph_node,
)


@orbit_langgraph_node("node:research")
def research_node(state: dict[str, object], ctx: TaskContext) -> dict[str, object]:
    client = OrbitOpenAIClient(ctx, step_key_prefix="lg")
    resp = client.chat.completions.create(
        model="gpt-4o-mini",
        messages=[{"role": "user", "content": f"Research topic: {state['topic']}"}],
    )
    return {"research": resp.choices[0].message.content if resp.choices else ""}


@orbit_langgraph_node("node:draft")
def draft_node(state: dict[str, object], ctx: TaskContext) -> dict[str, object]:
    client = OrbitOpenAIClient(ctx, step_key_prefix="lg")
    resp = client.chat.completions.create(
        model="gpt-4o-mini",
        messages=[{"role": "user", "content": f"Draft from: {state['research']}"}],
    )
    return {"draft": resp.choices[0].message.content if resp.choices else ""}


def run_graph(ctx: TaskContext) -> dict[str, object]:
    graph = OrbitStateGraph()
    graph.add_node("research", research_node)
    graph.add_node("draft", draft_node)
    graph.set_entry_point("research")
    graph.add_edge("research", "draft")
    graph.add_edge("draft", "__end__")

    checkpointer = OrbitLangGraphCheckpointer(ctx)
    runner = OrbitLangGraphRunner(graph, ctx, checkpointer=checkpointer)
    result = runner.invoke({"topic": "durable multi-agent kernels"}, thread_id="demo-thread")
    latest = checkpointer.get_tuple({"configurable": {"thread_id": "demo-thread"}})
    return {
        "result": result,
        "checkpoint_id": latest.config["configurable"]["checkpoint_id"] if latest else None,
    }
