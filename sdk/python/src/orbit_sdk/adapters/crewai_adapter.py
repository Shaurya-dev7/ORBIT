"""CrewAI & generic multi-agent tool bridge routed through ORBIT kernel syscalls."""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass, field
from typing import Any
from uuid import UUID

from orbit_sdk.adapters.openai_adapter import OrbitOpenAIClient
from orbit_sdk.context import TaskContext
from orbit_sdk.errors import StateNotFoundError
from orbit_sdk.models import CapabilityGrantDto, StateScope


class OrbitToolWrapper:
    """CrewAI / LangChain-compatible tool wrapper backed by ORBIT's Tool Gateway."""

    def __init__(
        self,
        ctx: TaskContext,
        tool_name: str,
        *,
        description: str = "",
        step_key_prefix: str = "tool",
        mutating: bool = False,
        args_schema: Any = None,
    ) -> None:
        self._ctx = ctx
        self.name = tool_name
        self.description = description or f"ORBIT-governed tool `{tool_name}`"
        self.args_schema = args_schema
        self._prefix = step_key_prefix
        self._mutating = mutating
        self._seq = 0

    def _next_step_key(self) -> str:
        self._seq += 1
        return f"{self._prefix}:{self.name}:{self._seq}"

    def _run(self, **kwargs: Any) -> Any:
        step_key = self._next_step_key()
        idem_key = f"{self._ctx.task_id}:{step_key}" if self._mutating else None
        resp = self._ctx.tool(
            step_key,
            self.name,
            arguments=kwargs,
            idempotency_key=idem_key,
        )
        return resp.get("output", resp)

    def run(self, **kwargs: Any) -> Any:
        return self._run(**kwargs)

    def __call__(self, **kwargs: Any) -> Any:
        return self._run(**kwargs)


def wrap_orbit_tool(
    ctx: TaskContext,
    tool_name: str,
    *,
    description: str = "",
    step_key_prefix: str = "tool",
    mutating: bool = False,
    args_schema: Any = None,
) -> OrbitToolWrapper:
    """Wraps a registered ORBIT gateway tool as a CrewAI/LangChain-compatible callable."""
    return OrbitToolWrapper(
        ctx,
        tool_name,
        description=description,
        step_key_prefix=step_key_prefix,
        mutating=mutating,
        args_schema=args_schema,
    )


@dataclass
class OrbitCrewAgent:
    """Duck-typed CrewAI Agent specification."""

    role: str
    goal: str
    agent_id: UUID | None = None
    agent_version: str = "1.0.0"
    backstory: str = ""
    tools: list[OrbitToolWrapper] = field(default_factory=list)
    required_capabilities: list[CapabilityGrantDto | dict[str, Any]] = field(
        default_factory=list
    )
    handler: Callable[[OrbitCrewTask, dict[str, Any], OrbitOpenAIClient], Any] | None = None


@dataclass
class OrbitCrewTask:
    """Duck-typed CrewAI Task specification with optional upstream dependencies."""

    description: str
    expected_output: str
    agent: OrbitCrewAgent
    context_tasks: list[OrbitCrewTask] = field(default_factory=list)
    step_key: str | None = None


class OrbitCrewRunner:
    """Executes a multi-agent CrewAI-style workflow using ORBIT's durable primitives."""

    def __init__(
        self,
        ctx: TaskContext,
        *,
        agents: list[OrbitCrewAgent],
        tasks: list[OrbitCrewTask],
        scope_id: str | UUID | None = None,
        use_child_tasks: bool = False,
    ) -> None:
        self._ctx = ctx
        self._agents = agents
        self._tasks = tasks
        self._scope_id = str(scope_id or ctx.task_id)
        self._use_child_tasks = use_child_tasks
        self._openai = OrbitOpenAIClient(ctx, step_key_prefix="crew")

    def _write_blackboard(self, key: str, value: Any) -> None:
        safe_key = key.replace(":", "_").replace("/", "_")
        try:
            existing = self._ctx.state_read(StateScope.WORKFLOW, self._scope_id, safe_key)
            ver = existing.version
        except StateNotFoundError:
            ver = 0
        self._ctx.state_write(
            StateScope.WORKFLOW, self._scope_id, safe_key, value, expected_version=ver
        )

    def kickoff(self, inputs: dict[str, Any] | None = None) -> dict[str, Any]:
        outputs_by_role: dict[str, Any] = {}
        ordered_outputs: list[dict[str, Any]] = []
        base_inputs = dict(inputs or {})

        for idx, crew_task in enumerate(self._tasks, start=1):
            agent = crew_task.agent
            step_key = crew_task.step_key or f"crew:{idx}:{agent.role}"

            context_payload: dict[str, Any] = {"inputs": base_inputs, "upstream": {}}
            for dep in crew_task.context_tasks:
                if dep.agent.role in outputs_by_role:
                    context_payload["upstream"][dep.agent.role] = outputs_by_role[
                        dep.agent.role
                    ]

            if (self._use_child_tasks or agent.required_capabilities) and agent.agent_id:
                child_id = self._ctx.spawn_child(
                    step_key,
                    agent_id=agent.agent_id,
                    agent_version=agent.agent_version,
                    input_data={
                        "description": crew_task.description,
                        "expected_output": crew_task.expected_output,
                        "context": context_payload,
                    },
                    capabilities=agent.required_capabilities,
                )
                result: Any = {"child_task_id": str(child_id), "role": agent.role}
            elif agent.handler is not None:
                result = self._ctx.step(
                    step_key,
                    lambda t=crew_task, c=context_payload: t.agent.handler(  # type: ignore[misc]
                        t, c, self._openai
                    ),
                    request_payload=context_payload,
                )
            else:
                def _default_llm(
                    t: OrbitCrewTask = crew_task,
                    c: dict[str, Any] = context_payload,
                    sk: str = step_key,
                ) -> dict[str, Any]:
                    comp = self._openai.chat.completions.create(
                        model="gpt-4o-mini",
                        messages=[
                            {
                                "role": "system",
                                "content": f"Role: {t.agent.role}\nGoal: {t.agent.goal}",
                            },
                            {
                                "role": "user",
                                "content": f"{t.description}\nContext: {c}",
                            },
                        ],
                        step_key=f"{sk}:llm",
                    )
                    return {
                        "role": t.agent.role,
                        "output": comp.choices[0].message.content if comp.choices else "",
                    }

                result = self._ctx.step(step_key, _default_llm, request_payload=context_payload)

            outputs_by_role[agent.role] = result
            self._write_blackboard(f"crew_output_{idx}_{agent.role}", result)
            ordered_outputs.append({"role": agent.role, "result": result})

        return {
            "final_output": ordered_outputs[-1]["result"] if ordered_outputs else None,
            "tasks": ordered_outputs,
        }
