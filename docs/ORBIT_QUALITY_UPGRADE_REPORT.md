# ORBIT Quality & Memory OS Upgrade Comparison Report

- **Mode:** `mock` | **Rounds:** `4` | **Chaos Profile:** `realistic`
- **Discovered Fleet:** `13` models across `1` providers

## 1. 3-Way Comparison (Old Track A vs. Old Track B vs. New Upgraded Track B)

| Metric | Old Track A (Outside) | Old Track B (Inside) | New Track B (OS Upgrade) |
| :--- | ---: | ---: | ---: |
| **Forensic Score (/100)** | **63.26** | **85.20** | **92.60** |
| Word Count | 3,782 | 4,526 | 723 |
| Unique Cited Sources | 44 | 27 | 7 |
| Body vs. References Parity | 19 == 39 (False) | 23 == 13 (False) | 7 == 7 (True) |
| Unconverted LaTeX Citations | 29 | 14 | 0 |
| `[PRE-2025]` Missing / False Pos | 4 / 0 | 1 / 0 | 0 / 0 |
| Hallucinated Citations | 3 | 1 | 0 |
| Kernel Verifications Run | 0 | 0 | 5 (cross-family=5, remediated=0) |
| Atomic Claims Verified / Repaired | 0 / 0 | 0 / 0 | 5 supported / 0 repaired (5 checks, 0 surgical) |
| FTS5 Searches / Hydrated | 0 / 0 | 13 / 40 (N+1) | 13 / 31 (1-RTT) |
| Hybrid RRF Searches / Hydrated | 0 / 0 | 0 / 0 | 69 RRF hits / 31 hydrated |
| Quarantined Extractions (Clean Parent) | 0 | 0 | 2 (parent_clean=True) |
| Total Tokens | 85,421 | 66,689 | 14,118 |
| Peak Single-Prompt Tokens | 9,386 | 5,972 | 2,509 |
| Total USD Cost | $0.03086 | $0.02539 | $0.00574 |
| Duration (s) | 201.42 | 94.36 | 4.86 |
| Compaction Tokens Saved | 0 | 1,393 | 1,393 |
| Taint-Blocked Calls | 0 | 1 | 1 |
| Crash Replayed Calls | 0 | 1 | 1 ($0.000118 avoided) |

## 2. Kernel Cross-Family Verification Trace (`producer -> verifier`)

- **Pairs:** pack1_intro: nvidia:nvidia/nemotron-3.5-super-vl-120b-a12b -> nvidia:moonshotai/kimi-k3.1-pro; pack2_empirical: nvidia:nvidia/nemotron-3.5-super-vl-120b-a12b -> nvidia:moonshotai/kimi-k3.1-pro; pack3_conflict: nvidia:moonshotai/kimi-k3.1-pro -> nvidia:nvidia/nemotron-3-ultra-550b-a55b; pack4_implications: nvidia:nvidia/nemotron-3.5-super-vl-120b-a12b -> nvidia:moonshotai/kimi-k3.1-pro; pack5_conclusion: nvidia:nvidia/nemotron-3.5-super-vl-120b-a12b -> nvidia:moonshotai/kimi-k3.1-pro
