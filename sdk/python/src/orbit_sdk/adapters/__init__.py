"""Drop-in thin framework adapters for ORBIT (`openai`, `langgraph`, `crewai`)."""

from __future__ import annotations

from orbit_sdk.adapters.crewai_adapter import (
    OrbitCrewAgent,
    OrbitCrewRunner,
    OrbitCrewTask,
    OrbitToolWrapper,
    wrap_orbit_tool,
)
from orbit_sdk.adapters.langgraph_adapter import (
    OrbitLangGraphCheckpointer,
    OrbitLangGraphRunner,
    OrbitStateGraph,
    orbit_langgraph_node,
)
from orbit_sdk.adapters.openai_adapter import (
    AsyncOrbitOpenAIClient,
    OrbitChatChoice,
    OrbitChatCompletion,
    OrbitChatMessage,
    OrbitCompletionUsage,
    OrbitOpenAIClient,
    orbit_openai_client_kwargs,
)

__all__ = [
    "AsyncOrbitOpenAIClient",
    "OrbitChatChoice",
    "OrbitChatCompletion",
    "OrbitChatMessage",
    "OrbitCompletionUsage",
    "OrbitCrewAgent",
    "OrbitCrewRunner",
    "OrbitCrewTask",
    "OrbitLangGraphCheckpointer",
    "OrbitLangGraphRunner",
    "OrbitOpenAIClient",
    "OrbitStateGraph",
    "OrbitToolWrapper",
    "orbit_langgraph_node",
    "orbit_openai_client_kwargs",
    "wrap_orbit_tool",
]
