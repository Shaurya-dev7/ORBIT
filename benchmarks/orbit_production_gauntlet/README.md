# ORBIT v1.0.0 — Reproducible Public Production Gauntlet

This benchmark compares **Track A (Unmanaged Python Control)** against **Track B (ORBIT v1.0.0 Kernel)** across 6 production failure scenarios (`G1`–`G6`) at `$0` API cost, running `k = 3` consecutive trials by default (`pass^3`).

## Quick Reproduction (1 Command)

```powershell
# 1. Build release orbitd (once)
cargo build --release --bin orbitd --bin orbit

# 2. Run the 6-scenario, 3-trial (pass^3) gauntlet
uv run --directory sdk/python python -u ../../benchmarks/orbit_production_gauntlet/run_gauntlet.py --trials 3 --ci-assert
```

## Methodology & Out-of-Band Grading

- **External Immutable Ledger (`mock_ledger.py`):** All LLM calls, `/v1/embeddings`, payment webhooks (`/webhooks/pay`), tool invocations (`/tools/logs`, `/tools/send_email`), and MCP tool calls (`/mcp`) are recorded by an independent HTTP server.
- **Zero Self-Grading:** Pass/fail verdicts inspect actual HTTP receipts, captured upstream prompts, and `orbit.db` SQLite rows—never trusting agent self-reports.
- **Outputs:**
  - `target/orbit_gauntlet_results.json` — Full run manifest and per-trial receipt metrics.
  - `benchmarks/orbit_production_gauntlet/RESULTS.md` — Formatted comparison table.
