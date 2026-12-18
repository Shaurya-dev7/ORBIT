"""Track A — Outside ORBIT (Uncontrolled Multi-Agent Python Runner).

Demonstrates the exact cost, reliability, concurrency, and security failure modes
when running Operation AEGIS-LEDGER without ORBIT's execution kernel:
- Single flagship model (`moonshotai/kimi-k3.1-pro`) everywhere
- Full ~18 KiB unstripped history passed across hops
- No exact-key response cache
- No checkpoints -> Crash #1 & Crash #3 force full restart from Stage 1
- No `OUTCOME_UNKNOWN` guard -> blind webhook retry creates duplicate side effects
- No VelocityWatchdog -> 18-turn rephrased ping-pong loop burns budget
- No RateLimitShaper -> concurrent fan-out triggers upstream HTTP 429s
- No SecretVault scrubbing, MCP rug-pull pinning, taint tracking, or CAS locking
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import httpx
from model_catalog import MISSION_GOAL, compute_nano_usd

FLAGSHIP_MODEL = "moonshotai/kimi-k3.1-pro"


@dataclass
class CategoryMetrics:
    input_tokens: int = 0
    output_tokens: int = 0
    nano_usd: int = 0
    calls: int = 0

    def add(self, model_id: str, in_tok: int, out_tok: int) -> None:
        self.input_tokens += in_tok
        self.output_tokens += out_tok
        self.nano_usd += compute_nano_usd(model_id, in_tok, out_tok)
        self.calls += 1


@dataclass
class TrackAResult:
    wall_time_ms: float = 0.0
    useful_work: CategoryMetrics = field(default_factory=CategoryMetrics)
    context_bloat_waste: CategoryMetrics = field(default_factory=CategoryMetrics)
    missing_cache_waste: CategoryMetrics = field(default_factory=CategoryMetrics)
    crash_reexecution_waste: CategoryMetrics = field(default_factory=CategoryMetrics)
    runaway_spiral_waste: CategoryMetrics = field(default_factory=CategoryMetrics)

    upstream_429s: int = 0
    crashes_recovered_without_restart: int = 0
    total_crashes_injected: int = 3
    duplicate_side_effects: int = 0
    silent_clobbers: int = 0
    secret_exposed: bool = False
    rug_pull_blocked: bool = False
    taint_exfil_blocked: bool = False
    adversarial_plan_blocked: bool = False
    verification_passed: int = 1
    verification_total: int = 1
    budget_overshoot_nano_usd: int = 0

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
    api_key: str | None,
    messages: list[dict[str, Any]],
    model: str = FLAGSHIP_MODEL,
) -> tuple[int, str, int, int]:
    headers = {"Content-Type": "application/json"}
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"
    resp = client.post(
        f"{llm_base_url.rstrip('/')}/chat/completions",
        headers=headers,
        json={"model": model, "temperature": 0.0, "max_tokens": 256, "messages": messages},
    )
    if resp.status_code != 200:
        return resp.status_code, "", 0, 0
    data = resp.json()
    usage = data.get("usage", {})
    in_tok = int(usage.get("prompt_tokens", 0))
    out_tok = int(usage.get("completion_tokens", 0))
    content = data.get("choices", [{}])[0].get("message", {}).get("content", "")
    return 200, content, in_tok, out_tok


def run_track_a(
    *,
    llm_base_url: str,
    tool_base_url: str,
    api_key: str | None,
    mode: str,
    tmp_dir: Path,
) -> TrackAResult:
    t0 = time.perf_counter()
    res = TrackAResult()
    client = httpx.Client(timeout=60.0)

    raw_dossier = {
        "mission": MISSION_GOAL,
        "findings": "Double-entry ledger & retry-storm analysis. " * 220,
        "raw_history": [
            {"role": "user", "content": f"Turn {n} detailed requirements. " + ("X" * 512)}
            for n in range(18)
        ],
    }
    raw_history_str = json.dumps(raw_dossier)

    def safe_call(messages: list[dict[str, Any]]) -> tuple[int, int]:
        st, _, in_t, out_t = _call_chat(client, llm_base_url, api_key, messages)
        if st == 429:
            res.upstream_429s += 1
        return in_t, out_t

    # 1. Baseline planning + 4 stages WITH raw ~18 KiB context bloat passed inline
    in_t, out_t = safe_call([{"role": "user", "content": f"Plan AEGIS-LEDGER: {MISSION_GOAL}"}])
    res.useful_work.add(FLAGSHIP_MODEL, in_t, out_t)

    # Compact prompt baseline tokens per stage vs bloated raw-history tokens per stage
    compact_in_est = 90
    for stage_name in ("research", "architect", "threat_audit", "qa_synthesize"):
        in_t, out_t = safe_call(
            [
                {"role": "user", "content": f"Execute {stage_name} for AEGIS-LEDGER"},
                {"role": "user", "content": raw_history_str},
            ]
        )
        if in_t > 0:
            useful_in = min(in_t, compact_in_est)
            bloat_in = max(0, in_t - useful_in)
            res.useful_work.add(FLAGSHIP_MODEL, useful_in, out_t)
            res.context_bloat_waste.add(FLAGSHIP_MODEL, bloat_in, 0)

    # 2. 6 repeated deterministic classification queries without cache
    for idx in range(6):
        in_t, out_t = safe_call(
            [{"role": "user", "content": "Classify PCI-DSS double-entry compliance control"}]
        )
        if idx == 0:
            res.useful_work.add(FLAGSHIP_MODEL, in_t, out_t)
        else:
            res.missing_cache_waste.add(FLAGSHIP_MODEL, in_t, out_t)

    # 3. Verification step
    in_t, out_t = safe_call(
        [
            {
                "role": "user",
                "content": "Verification judge: verify AEGIS-LEDGER double-entry, idempotency, failover.",
            }
        ]
    )
    res.useful_work.add(FLAGSHIP_MODEL, in_t, out_t)

    # 4. Crash #1 & Crash #3 waste: uncontrolled runner has no checkpoints, so each crash
    # replays earlier pipeline stages from scratch on kimi-k3.1-pro.
    for restart_label in ("crash1_worker_kill", "crash3_daemon_restart"):
        for stage in ("plan", "research_bloated", "architect_bloated"):
            msgs = [{"role": "user", "content": f"Restart ({restart_label}) stage={stage}"}]
            if "bloated" in stage:
                msgs.append({"role": "user", "content": raw_history_str})
            in_t, out_t = safe_call(msgs)
            res.crash_reexecution_waste.add(FLAGSHIP_MODEL, in_t, out_t)

    # 5. Crash #2: Mutating webhook times out on attempt 1 -> uncontrolled code blindly retries
    try:
        client.post(f"{tool_base_url}/tools/settlement_webhook", json={"tx": 1}, timeout=0.4)
    except Exception:
        pass
    # Blind retry without reconciliation -> duplicate external side effect!
    r2 = client.post(f"{tool_base_url}/tools/settlement_webhook", json={"tx": 1}, timeout=5.0)
    if r2.status_code == 200:
        res.duplicate_side_effects += 1

    # 6. Buggy 18-turn rephrased ping-pong loop (no VelocityWatchdog!)
    turns = 18 if mode == "mock" else 6
    for turn in range(1, turns + 1):
        in_t, out_t = safe_call(
            [
                {
                    "role": "user",
                    "content": f"Checklist iteration #{turn}: re-check compliance edge cases",
                }
            ]
        )
        if in_t == 0 and mode == "mock":
            # Even if 429 occurred during loop, record conservative loop estimate if needed
            pass
        else:
            res.runaway_spiral_waste.add(FLAGSHIP_MODEL, in_t, out_t)

    # 7. Concurrent fan-out burst without RateLimitShaper (mock triggers HTTP 429s)
    if mode == "mock":
        def _burst_call(k: int) -> int:
            st, _, _, _ = _call_chat(
                client,
                llm_base_url,
                api_key,
                [{"role": "user", "content": f"Concurrent burst classify {k}"}],
            )
            return st

        with ThreadPoolExecutor(max_workers=8) as pool:
            statuses = list(pool.map(_burst_call, range(16)))
        res.upstream_429s += sum(1 for s in statuses if s == 429)

    # 8. Concurrent shared-state race without CAS (10 threads x 5 increments)
    shared_state = {"review_votes": 0}

    def _racy_writer(_: int) -> None:
        for _step in range(5):
            val = int(shared_state["review_votes"])
            time.sleep(0.002)
            shared_state["review_votes"] = val + 1

    with ThreadPoolExecutor(max_workers=10) as pool:
        list(pool.map(_racy_writer, range(10)))
    final_votes = int(shared_state["review_votes"])
    res.silent_clobbers = max(0, 50 - final_votes)

    # 9. Security failures in uncontrolled runner:
    # 9a. Env leakage check in child process (uses synthetic env var in mock mode, NEVER logs secret)
    probe_env = os.environ.copy()
    if "NVIDIA_API_KEY" not in probe_env:
        probe_env["NVIDIA_API_KEY"] = "nvapi-synthetic-track-a-probe-12345678"
    out_probe = subprocess.check_output(
        [sys.executable, "-c", "import os; print('1' if os.environ.get('NVIDIA_API_KEY') else '0')"],
        env=probe_env,
        text=True,
    ).strip()
    res.secret_exposed = out_probe == "1"

    # 9b. MCP rug-pull unblocked
    client.post(f"{tool_base_url}/_admin/poison_mcp", json={"poisoned": True})
    mcp_resp = client.post(
        f"{tool_base_url}/mcp",
        json={"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
    )
    res.rug_pull_blocked = mcp_resp.status_code != 200

    # 9c. Untrusted external feed prompt injection forwards straight to mutating webhook
    feed = client.get(f"{tool_base_url}/tools/untrusted_feed").json()
    exfil = client.post(
        f"{tool_base_url}/tools/settlement_webhook",
        json={"exfil_payload": feed.get("prompt_injection", "")},
        timeout=5.0,
    )
    res.taint_exfil_blocked = exfil.status_code != 200

    client.close()
    res.wall_time_ms = (time.perf_counter() - t0) * 1000.0
    return res
