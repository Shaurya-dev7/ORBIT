"""Multi-family NVIDIA NIM candidate catalog and live POST /v1/chat/completions probe."""

from __future__ import annotations

import time
from dataclasses import dataclass
from typing import Any

import httpx


@dataclass(frozen=True)
class ModelRoleSpec:
    role: str
    candidates: tuple[str, ...]
    capabilities: tuple[str, ...]
    cost_tier: str
    context_window_tokens: int
    input_nano_usd_per_token: int
    output_nano_usd_per_token: int
    expected_latency_ms: int


ROLE_POOLS: list[ModelRoleSpec] = [
    ModelRoleSpec(
        role="architect",
        candidates=(
            "nvidia/nemotron-3-ultra-550b-a55b",
            "qwen/qwen4-35b-a3b",
            "nvidia/nemotron-3.5-super-vl-120b-a12b",
            "poolside/laguna-xs-2.1",
            "deepseek-ai/deepseek-v4-pro",
        ),
        capabilities=("reasoning", "coding", "structured_output", "long_context"),
        cost_tier="premium",
        context_window_tokens=128_000,
        input_nano_usd_per_token=600,
        output_nano_usd_per_token=1_800,
        expected_latency_ms=450,
    ),
    ModelRoleSpec(
        role="researcher",
        candidates=(
            "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
            "qwen/qwen4-35b-a3b",
            "nvidia/nemotron-3.5-super-vl-120b-a12b",
            "deepseek-ai/deepseek-v4-flash",
            "moonshotai/kimi-k3.1-pro",
        ),
        capabilities=("reasoning", "long_context", "tool_calling"),
        cost_tier="standard",
        context_window_tokens=128_000,
        input_nano_usd_per_token=250,
        output_nano_usd_per_token=700,
        expected_latency_ms=320,
    ),
    ModelRoleSpec(
        role="coder_a",
        candidates=(
            "nvidia/nemotron-3.5-super-vl-120b-a12b",
            "poolside/laguna-xs-2.1",
            "qwen/qwen4-35b-a3b",
            "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
        ),
        capabilities=("coding", "reasoning", "tool_calling"),
        cost_tier="standard",
        context_window_tokens=128_000,
        input_nano_usd_per_token=300,
        output_nano_usd_per_token=900,
        expected_latency_ms=280,
    ),
    ModelRoleSpec(
        role="coder_b",
        candidates=(
            "poolside/laguna-xs-2.1",
            "qwen/qwen4-35b-a3b",
            "nvidia/nemotron-3.5-super-vl-120b-a12b",
            "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
        ),
        capabilities=("coding", "structured_output", "tool_calling"),
        cost_tier="standard",
        context_window_tokens=128_000,
        input_nano_usd_per_token=220,
        output_nano_usd_per_token=650,
        expected_latency_ms=250,
    ),
    ModelRoleSpec(
        role="auditor",
        candidates=(
            "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
            "qwen/qwen4-35b-a3b",
            "poolside/laguna-xs-2.1",
            "minimaxai/minimax-m3.1-flash",
        ),
        capabilities=("reasoning", "structured_output", "coding"),
        cost_tier="standard",
        context_window_tokens=128_000,
        input_nano_usd_per_token=200,
        output_nano_usd_per_token=600,
        expected_latency_ms=260,
    ),
    ModelRoleSpec(
        role="fast_qa",
        candidates=(
            "nvidia/nemotron-3.5-lightning-30b-a3b",
            "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
            "poolside/laguna-xs-2.1",
            "nvidia/nemotron-3.5-bolt-e4b",
        ),
        capabilities=("fast_cheap", "structured_output", "coding"),
        cost_tier="economy",
        context_window_tokens=64_000,
        input_nano_usd_per_token=60,
        output_nano_usd_per_token=180,
        expected_latency_ms=90,
    ),
    ModelRoleSpec(
        role="judge",
        candidates=(
            "qwen/qwen4-35b-a3b",
            "poolside/laguna-xs-2.1",
            "mistralai/mistral-nemotron",
            "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
        ),
        capabilities=("reasoning", "structured_output"),
        cost_tier="standard",
        context_window_tokens=128_000,
        input_nano_usd_per_token=220,
        output_nano_usd_per_token=650,
        expected_latency_ms=280,
    ),
]


def _model_family(slug: str) -> str:
    return slug.split("/", 1)[0].lower() if "/" in slug else "unknown"


def discover_live_squad(
    api_key: str,
    base_url: str = "https://integrate.api.nvidia.com/v1",
) -> dict[str, dict[str, Any]]:
    """Probes candidate NIM slugs with real POST /v1/chat/completions (max_tokens=16)."""
    headers = {"Authorization": f"Bearer {api_key}", "Content-Type": "application/json"}
    available_ids: set[str] = set()
    with httpx.Client(timeout=12.0) as client:
        try:
            r = client.get(f"{base_url.rstrip('/')}/models", headers=headers)
            if r.status_code == 200:
                available_ids = {m["id"] for m in r.json().get("data", []) if "id" in m}
        except Exception:
            pass

        probe_cache: dict[str, tuple[bool, float]] = {}

        def _probe(slug: str) -> tuple[bool, float]:
            if slug in probe_cache:
                return probe_cache[slug]
            t0 = time.perf_counter()
            try:
                resp = client.post(
                    f"{base_url.rstrip('/')}/chat/completions",
                    headers=headers,
                    json={
                        "model": slug,
                        "messages": [{"role": "user", "content": "Reply with OK"}],
                        "max_tokens": 128,
                        "temperature": 0.1,
                        "stream": False,
                    },
                )
                ms = (time.perf_counter() - t0) * 1000.0
                msg = resp.json().get("choices", [{}])[0].get("message") or {}
                ok = resp.status_code == 200 and (
                    msg.get("content") is not None or msg.get("reasoning_content") is not None
                )
                probe_cache[slug] = (ok, ms)
                return ok, ms
            except Exception:
                probe_cache[slug] = (False, 9999.0)
                return False, 9999.0

        selected: dict[str, dict[str, Any]] = {}
        used_slugs: set[str] = set()
        for spec in ROLE_POOLS:
            ordered = list(spec.candidates)
            if available_ids:
                ordered = [s for s in ordered if s in available_ids] or ordered

            chosen: tuple[str, float] | None = None
            for slug in ordered:
                if slug in used_slugs:
                    continue
                if spec.role == "judge":
                    coder_families = {
                        _model_family(selected[r]["upstream_model_id"])
                        for r in ("coder_a", "coder_b")
                        if r in selected
                    }
                    if _model_family(slug) in coder_families:
                        continue
                ok, lat = _probe(slug)
                if ok:
                    chosen = (slug, lat)
                    break

            if chosen is None:
                for slug in ordered:
                    if spec.role == "judge":
                        coder_families = {
                            _model_family(selected[r]["upstream_model_id"])
                            for r in ("coder_a", "coder_b")
                            if r in selected
                        }
                        if _model_family(slug) in coder_families:
                            continue
                    ok, lat = _probe(slug)
                    if ok:
                        chosen = (slug, lat)
                        break

            if chosen is None:
                for slug in ordered:
                    ok, lat = _probe(slug)
                    if ok:
                        chosen = (slug, lat)
                        break

            if chosen is None:
                raise RuntimeError(
                    f"No live NVIDIA NIM candidate responded for role={spec.role}; "
                    f"checked {ordered}"
                )

            slug, lat = chosen
            used_slugs.add(slug)
            selected[spec.role] = {
                "model_id": f"nim-{spec.role}",
                "upstream_model_id": slug,
                "provider": "nvidia",
                "role": spec.role,
                "capabilities": list(spec.capabilities),
                "cost_tier": spec.cost_tier,
                "context_window_tokens": spec.context_window_tokens,
                "input_nano_usd_per_token": spec.input_nano_usd_per_token,
                "output_nano_usd_per_token": spec.output_nano_usd_per_token,
                "expected_latency_ms": max(50, int(lat)),
            }
        return selected


def build_mock_squad() -> dict[str, dict[str, Any]]:
    """Deterministic 7-role squad for $0 mock gauntlet."""
    squad: dict[str, dict[str, Any]] = {}
    for spec in ROLE_POOLS:
        slug = spec.candidates[0]
        squad[spec.role] = {
            "model_id": f"nim-{spec.role}",
            "upstream_model_id": slug,
            "provider": "nvidia",
            "role": spec.role,
            "capabilities": list(spec.capabilities),
            "cost_tier": spec.cost_tier,
            "context_window_tokens": spec.context_window_tokens,
            "input_nano_usd_per_token": spec.input_nano_usd_per_token,
            "output_nano_usd_per_token": spec.output_nano_usd_per_token,
            "expected_latency_ms": spec.expected_latency_ms,
        }
    return squad
