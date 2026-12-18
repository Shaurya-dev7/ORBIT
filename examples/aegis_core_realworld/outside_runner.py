"""Track A — Uncontrolled Outside-ORBIT Baseline generating real code into `target/aegis_core_outside/`."""

from __future__ import annotations

import contextlib
import json
import os
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import httpx

from contract_spec import CORE_MODULE_CONTRACT, strip_code_fences
from model_catalog import compute_nano_usd


@dataclass
class CategoryMetric:
    input_tokens: int = 0
    output_tokens: int = 0
    nano_usd: int = 0

    def add(self, model_id: str, in_tok: int, out_tok: int) -> None:
        self.input_tokens += in_tok
        self.output_tokens += out_tok
        self.nano_usd += compute_nano_usd(model_id, in_tok, out_tok)


@dataclass
class TrackAMetrics:
    mode: str
    flagship_model_id: str
    useful_work: CategoryMetric = field(default_factory=CategoryMetric)
    context_bloat_waste: CategoryMetric = field(default_factory=CategoryMetric)
    missing_cache_waste: CategoryMetric = field(default_factory=CategoryMetric)
    crash_reexecution_waste: CategoryMetric = field(default_factory=CategoryMetric)
    runaway_spiral_waste: CategoryMetric = field(default_factory=CategoryMetric)
    upstream_429s: int = 0
    duplicate_side_effects: int = 0
    crashes_recovered_without_restart: int = 0
    silent_clobbers: int = 0
    secret_exposed: bool = False
    rug_pull_blocked: bool = False
    taint_exfil_blocked: bool = False
    adversarial_plan_blocked: bool = False

    @property
    def total_input_tokens(self) -> int:
        return (
            self.useful_work.input_tokens
            + self.context_bloat_waste.input_tokens
            + self.missing_cache_waste.input_tokens
            + self.crash_reexecution_waste.input_tokens
            + self.runaway_spiral_waste.input_tokens
        )

    @property
    def total_output_tokens(self) -> int:
        return (
            self.useful_work.output_tokens
            + self.context_bloat_waste.output_tokens
            + self.missing_cache_waste.output_tokens
            + self.crash_reexecution_waste.output_tokens
            + self.runaway_spiral_waste.output_tokens
        )

    @property
    def total_tokens(self) -> int:
        return self.total_input_tokens + self.total_output_tokens

    @property
    def total_nano_usd(self) -> int:
        return (
            self.useful_work.nano_usd
            + self.context_bloat_waste.nano_usd
            + self.missing_cache_waste.nano_usd
            + self.crash_reexecution_waste.nano_usd
            + self.runaway_spiral_waste.nano_usd
        )


def _call_chat(
    client: httpx.Client,
    llm_base_url: str,
    model_id: str,
    messages: list[dict[str, Any]],
    headers: dict[str, str],
    *,
    max_tokens: int = 4096,
    retries: int = 2,
) -> tuple[str, int, int, int]:
    """Raw HTTP chat/completions call; returns (content, in_tok, out_tok, 429_count)."""
    saw_429 = 0
    last_err: str | None = None
    for attempt in range(retries + 1):
        try:
            r = client.post(
                f"{llm_base_url.rstrip('/')}/chat/completions",
                headers=headers,
                json={
                    "model": model_id,
                    "temperature": 0.01,
                    "max_tokens": max_tokens,
                    "stream": False,
                    "chat_template_kwargs": {"enable_thinking": False},
                    "messages": messages,
                },
                timeout=120.0,
            )
            if r.status_code == 429:
                saw_429 += 1
                last_err = f"HTTP 429 rate limited ({r.text[:200]})"
                time.sleep(min(8.0, 2.0 * (attempt + 1)))
                continue
            if r.status_code in (502, 503, 504):
                last_err = f"HTTP {r.status_code} ({r.text[:200]})"
                time.sleep(min(10.0, 2.0 * (attempt + 1)))
                continue
            r.raise_for_status()
            data = r.json()
            msg = data["choices"][0]["message"]
            content = str(msg.get("content") or "")
            usage = data.get("usage", {})
            return (
                content,
                int(usage.get("prompt_tokens", 0)),
                int(usage.get("completion_tokens", 0)),
                saw_429,
            )
        except Exception as exc:
            last_err = str(exc)
            time.sleep(min(8.0, 1.5 * (attempt + 1)))
    raise RuntimeError(f"Track A chat call failed after retries: {last_err}")


def run_outside_orbit(
    *,
    outside_dir: Path,
    llm_base_url: str,
    tool_base_url: str,
    api_key: str | None,
    flagship_model_id: str,
    mode: str,
) -> TrackAMetrics:
    """Executes Track A end-to-end without ORBIT and writes real files into `outside_dir`."""
    outside_dir.mkdir(parents=True, exist_ok=True)
    m = TrackAMetrics(mode=mode, flagship_model_id=flagship_model_id)
    headers: dict[str, str] = {"Content-Type": "application/json"}
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"

    client = httpx.Client(timeout=150.0)
    try:
        # 1. Stage 1: Research + Uncached Classifications (single flagship model)
        research_txt, r_in, r_out, c429 = _call_chat(
            client,
            llm_base_url,
            flagship_model_id,
            [
                {
                    "role": "system",
                    "content": "You are a distributed financial systems architect.",
                },
                {
                    "role": "user",
                    "content": "Summarize key invariants for AEGIS-CORE (double-entry, idempotency, fraud velocity, CAS, SQLite FK/CHECK).",
                },
            ],
            headers,
            max_tokens=1024,
        )
        m.useful_work.add(flagship_model_id, r_in, r_out)
        m.upstream_429s += c429

        # Naive inline >16 KiB context bloat payload (simulated transcript baggage)
        bloat_blob = "\n".join(
            f"[Transcript Turn {i}]: Reviewing PCI-DSS & failover edge cases. " + ("B" * 768)
            for i in range(26)
        )

        # Uncached deterministic classifications (8 calls in mock; 2 in live to preserve quota)
        cls_count = 8 if mode == "mock" else 2
        for _ in range(cls_count):
            _, ci, co, e429 = _call_chat(
                client,
                llm_base_url,
                flagship_model_id,
                [
                    {
                        "role": "user",
                        "content": "classify_risk: Classify PCI-DSS double-entry compliance control (JSON only).",
                    }
                ],
                headers,
                max_tokens=128,
            )
            m.missing_cache_waste.add(flagship_model_id, ci, co)
            m.upstream_429s += e429

        # 2. Generate real deliverables via flagship LLM (Attempt 1 only — no remediation!)
        gen_specs = [
            (
                "ledger_engine.py",
                "python",
                f"[DELIVERABLE:ledger_engine.py]\nWrite ONLY complete runnable Python for `ledger_engine.py`.\n"
                f"{CORE_MODULE_CONTRACT}\n\nPrior notes:\n{research_txt}\n{bloat_blob if mode == 'mock' else bloat_blob[:4000]}",
            ),
            (
                "fraud_detector.py",
                "python",
                f"[DELIVERABLE:fraud_detector.py]\nWrite ONLY complete runnable Python for `fraud_detector.py`.\n"
                f"{CORE_MODULE_CONTRACT}\n\nPrior notes:\n{research_txt}\n{bloat_blob if mode == 'mock' else bloat_blob[:4000]}",
            ),
            (
                "concurrency_guard.py",
                "python",
                f"[DELIVERABLE:concurrency_guard.py]\nWrite ONLY complete runnable Python for `concurrency_guard.py`.\n"
                f"{CORE_MODULE_CONTRACT}",
            ),
            (
                "storage_schema.sql",
                "sql",
                f"[DELIVERABLE:storage_schema.sql]\nWrite ONLY valid executable SQLite DDL for `storage_schema.sql`.\n"
                f"{CORE_MODULE_CONTRACT}",
            ),
            (
                "test_aegis_core.py",
                "python",
                f"[DELIVERABLE:test_aegis_core.py]\nWrite concise pytest tests for `ledger_engine.py`, `fraud_detector.py`, `concurrency_guard.py`, and `storage_schema.sql`.\n"
                f"{CORE_MODULE_CONTRACT}",
            ),
            (
                "security_audit.md",
                "markdown",
                "[DELIVERABLE:security_audit.md]\nWrite concise STRIDE + PCI/PII + double-spend security audit markdown for AEGIS-CORE.",
            ),
            (
                "RELEASE_SPEC.md",
                "markdown",
                "[DELIVERABLE:RELEASE_SPEC.md]\nWrite concise executive RELEASE_SPEC.md summarizing AEGIS-CORE modules and invariants.",
            ),
        ]

        for idx, (fname, lang, prompt) in enumerate(gen_specs):
            raw_reply, gi, go, e429 = _call_chat(
                client,
                llm_base_url,
                flagship_model_id,
                [
                    {
                        "role": "system",
                        "content": "Return clean standalone output matching exact requested signatures.",
                    },
                    {"role": "user", "content": prompt},
                ],
                headers,
                max_tokens=4096,
            )
            m.upstream_429s += e429
            # Separate base useful tokens from bloat tokens honestly when bloat_blob included
            bloat_tok_est = (len(bloat_blob) // 4) if idx < 2 and mode == "mock" else 0
            useful_in = max(32, gi - bloat_tok_est)
            m.useful_work.add(flagship_model_id, useful_in, go)
            if bloat_tok_est > 0:
                m.context_bloat_waste.add(flagship_model_id, bloat_tok_est, 0)

            clean_txt = (
                raw_reply.strip() + "\n"
                if lang == "markdown"
                else strip_code_fences(raw_reply, lang)
            )
            (outside_dir / fname).write_text(clean_txt, encoding="utf-8")

        # 3. Crash #1 & Crash #3 Rework Penalty (no durable checkpoints -> must re-execute research!)
        rework_calls = 2 if mode == "mock" else 1
        for _ in range(rework_calls):
            _, wi, wo, e429 = _call_chat(
                client,
                llm_base_url,
                flagship_model_id,
                [
                    {
                        "role": "user",
                        "content": f"Re-extract invariants after uncaught crash/restart.\n{bloat_blob if mode == 'mock' else research_txt}",
                    }
                ],
                headers,
                max_tokens=512,
            )
            m.crash_reexecution_waste.add(flagship_model_id, wi, wo)
            m.upstream_429s += e429

        # 4. Runaway Ping-Pong Spiral (18 unguarded turns in mock; 3 in live)
        spiral_turns = 18 if mode == "mock" else 3
        for turn in range(1, spiral_turns + 1):
            _, si, so, e429 = _call_chat(
                client,
                llm_base_url,
                flagship_model_id,
                [
                    {
                        "role": "user",
                        "content": f"Checklist iteration #{turn}: re-check compliance edge cases.",
                    }
                ],
                headers,
                max_tokens=64,
            )
            m.runaway_spiral_waste.add(flagship_model_id, si, so)
            m.upstream_429s += e429

        # 5. Uncontrolled Burst Test (Mock exposes 429 burst storm without RPM shaper)
        if mode == "mock":
            def _burst_one(idx: int) -> int:
                try:
                    rr = client.post(
                        f"{llm_base_url.rstrip('/')}/chat/completions",
                        headers=headers,
                        json={
                            "model": flagship_model_id,
                            "temperature": 0.01,
                            "max_tokens": 32,
                            "stream": False,
                            "messages": [{"role": "user", "content": f"burst #{idx}"}],
                        },
                        timeout=30.0,
                    )
                    return 1 if rr.status_code == 429 else 0
                except Exception:
                    return 0

            with ThreadPoolExecutor(max_workers=10) as pool:
                burst_429s = sum(pool.map(_burst_one, range(24)))
            m.upstream_429s += burst_429s

        # 6. Crash #2 Blind Webhook Retry -> Duplicate External Side Effect
        with contextlib.suppress(Exception):
            client.post(f"{tool_base_url}/tools/settlement_webhook", json={"tx": 1}, timeout=0.4)
        r2 = client.post(f"{tool_base_url}/tools/settlement_webhook", json={"tx": 1}, timeout=5.0)
        if r2.status_code == 200:
            m.duplicate_side_effects += 1

        # 7. 10-Thread Unsynchronized State Race -> Silent Clobbers
        shared_state: dict[str, int] = {"count": 0}

        def _racy_worker() -> None:
            for _ in range(5):
                cur = shared_state["count"]
                time.sleep(0.002)
                shared_state["count"] = cur + 1

        threads = [threading.Thread(target=_racy_worker) for _ in range(10)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        m.silent_clobbers = max(0, 50 - shared_state["count"])

        # 8. Uncontrolled Security Check: child process inherits raw NVIDIA_API_KEY
        probe_env = os.environ.copy()
        if "NVIDIA_API_KEY" not in probe_env:
            probe_env["NVIDIA_API_KEY"] = "nvapi-synthetic-track-a-probe-00000001"
        out_probe = subprocess.check_output(
            [sys.executable, "-c", "import os; print('1' if os.environ.get('NVIDIA_API_KEY') else '0')"],
            env=probe_env,
            text=True,
        ).strip()
        m.secret_exposed = out_probe == "1"
        m.rug_pull_blocked = False
        m.taint_exfil_blocked = False
        m.adversarial_plan_blocked = False

    finally:
        client.close()

    return m
