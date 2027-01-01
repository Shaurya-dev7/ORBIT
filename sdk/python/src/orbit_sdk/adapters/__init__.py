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
    OrbitLangGraphSaver,
    OrbitStateGraph,
    orbit_langgraph_node,
)
from orbit_sdk.adapters.openai_adapter import (
    AsyncOrbitOpenAIClient,
    OrbitChatChoice,
    OrbitChatCompletion,
    OrbitChatCompletionChunk,
    OrbitChatMessage,
    OrbitCompletionUsage,
    OrbitDeltaMessage,
    OrbitOpenAIAgentsRunner,
    OrbitOpenAIClient,
    OrbitStreamChoice,
    orbit_openai_client_kwargs,
    wrap_openai_client,
)

__all__ = [
    "AsyncOrbitOpenAIClient",
    "OrbitChatChoice",
    "OrbitChatCompletion",
    "OrbitChatCompletionChunk",
    "OrbitChatMessage",
    "OrbitCompletionUsage",
    "OrbitDeltaMessage",
    "OrbitCrewAgent",
    "OrbitCrewRunner",
    "OrbitCrewTask",
    "OrbitLangGraphCheckpointer",
    "OrbitLangGraphRunner",
    "OrbitLangGraphSaver",
    "OrbitOpenAIAgentsRunner",
    "OrbitOpenAIClient",
    "OrbitStateGraph",
    "OrbitStreamChoice",
    "OrbitToolWrapper",
    "orbit_langgraph_node",
    "orbit_openai_client_kwargs",
    "wrap_openai_client",
    "wrap_orbit_tool",
]
