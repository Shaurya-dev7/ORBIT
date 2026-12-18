"""Registered 7-model NVIDIA NIM squad & commercial pricing math (Outside vs. Inside ORBIT)."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any


@dataclass(frozen=True)
class NvidiaModelDef:
    model_id: str
    cost_tier: str  # "economy" | "standard" | "premium"
    input_nano_usd_per_token: int
    output_nano_usd_per_token: int
    expected_latency_ms: int
    capabilities: list[str]
    context_window_tokens: int
    role: str
    mock_delay_ms: int = 8

    @property
    def input_usd_per_1m(self) -> float:
        return self.input_nano_usd_per_token / 1_000.0

    @property
    def output_usd_per_1m(self) -> float:
        return self.output_nano_usd_per_token / 1_000.0


# Exact partner serverless rates ($1.00 / 1M tokens == 1,000 nano-USD / token)
NVIDIA_MODELS: list[NvidiaModelDef] = [
    NvidiaModelDef(
        model_id="nvidia/nemotron-3-ultra-550b-a55b",
        cost_tier="premium",
        input_nano_usd_per_token=500,
        output_nano_usd_per_token=2200,
        expected_latency_ms=45,
        capabilities=["reasoning", "coding", "tool_calling", "structured_output", "long_context"],
        context_window_tokens=128_000,
        role="Chief Planner (POST /v1/plans)",
        mock_delay_ms=14,
    ),
    NvidiaModelDef(
        model_id="moonshotai/kimi-k3.1-pro",
        cost_tier="premium",
        input_nano_usd_per_token=2000,
        output_nano_usd_per_token=10000,
        expected_latency_ms=65,
        capabilities=["reasoning", "coding", "tool_calling", "structured_output", "long_context"],
        context_window_tokens=128_000,
        role="Final Verifier (LlmJudge) & Track A Flagship Baseline",
        mock_delay_ms=18,
    ),
    NvidiaModelDef(
        model_id="nvidia/nemotron-3.5-super-vl-120b-a12b",
        cost_tier="standard",
        input_nano_usd_per_token=150,
        output_nano_usd_per_token=500,
        expected_latency_ms=25,
        capabilities=["reasoning", "coding", "tool_calling", "structured_output"],
        context_window_tokens=64_000,
        role="Lead Systems Architect / Coder (Primary)",
        mock_delay_ms=9,
    ),
    NvidiaModelDef(
        model_id="poolside/laguna-xs-2.1",
        cost_tier="standard",
        input_nano_usd_per_token=150,
        output_nano_usd_per_token=500,
        expected_latency_ms=25,
        capabilities=["coding", "tool_calling", "structured_output"],
        context_window_tokens=64_000,
        role="Systems Coder Fallback (allow_tier_downgrade=false)",
        mock_delay_ms=9,
    ),
    NvidiaModelDef(
        model_id="minimaxai/minimax-m3.1-flash",
        cost_tier="standard",
        input_nano_usd_per_token=150,
        output_nano_usd_per_token=600,
        expected_latency_ms=25,
        capabilities=["reasoning", "coding", "tool_calling", "structured_output"],
        context_window_tokens=64_000,
        role="Cybersecurity & Threat-Model Auditor",
        mock_delay_ms=9,
    ),
    NvidiaModelDef(
        model_id="nvidia/nemotron-3.5-lightning-30b-a3b",
        cost_tier="economy",
        input_nano_usd_per_token=50,
        output_nano_usd_per_token=160,
        expected_latency_ms=10,
        capabilities=["fast_cheap", "structured_output", "tool_calling", "reasoning"],
        context_window_tokens=32_000,
        role="High-Volume Research Extractor, Classifier & Cached Sub-Queries",
        mock_delay_ms=4,
    ),
    NvidiaModelDef(
        model_id="nvidia/llama-3.1-nemotron-safety-guard-8b-v3",
        cost_tier="economy",
        input_nano_usd_per_token=30,
        output_nano_usd_per_token=60,
        expected_latency_ms=8,
        capabilities=["fast_cheap", "structured_output"],
        context_window_tokens=16_000,
        role="Multilingual Safety / Compliance Gate",
        mock_delay_ms=3,
    ),
]

MODEL_BY_ID: dict[str, NvidiaModelDef] = {m.model_id: m for m in NVIDIA_MODELS}

MISSION_GOAL = (
    "Architect, implement, threat-model, and verify a fault-tolerant multi-currency "
    "Payment & Webhook Settlement Engine covering idempotent double-entry ledgers, "
    "double-spend prevention, exponential retry storm mitigation, PCI/PII redaction, "
    "and multi-region failover."
)


def compute_nano_usd(model_id: str, input_tokens: int, output_tokens: int) -> int:
    spec = MODEL_BY_ID.get(model_id)
    if spec is None:
        spec = MODEL_BY_ID["moonshotai/kimi-k3.1-pro"]
    return (
        input_tokens * spec.input_nano_usd_per_token
        + output_tokens * spec.output_nano_usd_per_token
    )


def nano_to_usd(nano_usd: int) -> float:
    return nano_usd / 1_000_000_000.0


def to_register_payload(m: NvidiaModelDef, provider: str = "nvidia") -> dict[str, Any]:
    return {
        "model_id": m.model_id,
        "provider": provider,
        "display_name": m.model_id,
        "capabilities": m.capabilities,
        "context_window_tokens": m.context_window_tokens,
        "cost_tier": m.cost_tier,
        "input_nano_usd_per_token": m.input_nano_usd_per_token,
        "output_nano_usd_per_token": m.output_nano_usd_per_token,
        "expected_latency_ms": m.expected_latency_ms,
        "health": "healthy",
        "enabled": True,
    }
