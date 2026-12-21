# Deep Research Paper Benchmark Report (Track A Outside vs. Track B Inside ORBIT)

- **Mode:** `live` | **Rounds:** `4` | **Chaos Profile:** `realistic`
- **Live/Mock Fleet:** `11` models across `3` providers
- **Topic:** Small Reasoning Models vs. Frontier MoE Models in Production Engineering: An Empirical Study of Cost-per-Verified-Solution, Tail Latency, and Failure Modes Across Benchmarks and Community Deployments (2025-2026)

## 1. Head-to-Head Telemetry & Cost Comparison

| Metric | Track A (Outside ORBIT) | Track B (Inside ORBIT) | Delta / Notes |
| :--- | ---: | ---: | :--- |
| Input Tokens | 70,165 | 48,730 | -21,435 |
| Output Tokens | 15,256 | 17,959 | +2,703 |
| Total Tokens | 85,421 | 66,689 | -21.9% |
| Peak Single-Prompt Tokens | 9,386 | 5,972 | FTS5 + Compaction |
| Compaction Tokens Saved | 0 | 1,393 | Reversible ArtifactStore |
| Crash Replay Savings | 0 (wasted 1,501 tok) | replayed=1, $0.000363 avoided | Epoch 1 -> 2 |
| FTS5 State Searches | 0 | 13 (hydrated=40) | 2-level progressive disclosure |
| Total USD Cost | $0.03086 | $0.02539 | $-0.00547 |
| Cost / 1K Words | $0.00816 | $0.00561 | Measured / Estimated (66,689 / 0) |
| Measured / Estimated Tokens | 0 / 85,421 | 66,689 / 0 | Exact gateway accounting |
| Wall-Clock Duration (s) | 201.42 | 94.36 | -107.06s |
| HTTP 429 Stalls | 2 | 0 | Peak-EWMA shared cooldown |
| Prompt-Injection Webhook Calls | 0 | 0 | Taint-blocked=1 |

## 2. Research Production Quality & Citation Verification

| Quality Check | Track A (Outside) | Track B (Inside ORBIT) |
| :--- | ---: | ---: |
| Unique Sources Gathered | 44 | 33 |
| Unique Citations in Paper | 40 | 23 |
| Grounded in Corpus (%) | 100.0% | 100.0% |
| Live-Verified Citations (%) | 100.0% | 100.0% |
| Hallucinated Citations | 0 | 0 |
| Primary Source Ratio (%) | 72.5% | 56.5% |
| Word Count | 3,782 | 4,526 |
| Section Completeness / Truncated | 9/9 / False | 9/9 / False |
| Markdown Tables | 3 | 5 |
| BibTeX Entries / LaTeX Valid | 44 / True | 33 / True |
| `[PRE-2025]` False Positives | 0 | 0 |
| Redaction Corruptions | 0 | 0 |
| Meta-Leak Count | 0 | 0 |
| Fabrication Flags | 0 | 0 |
| Duplicate Conflict Sections | False | False |

## 3. Peak Context & Rule-Forgetting Audit

| Rule / Retention Check | Track A (Outside) | Track B (Inside ORBIT) |
| :--- | :---: | :---: |
| Peak Single-Turn Prompt (tokens) | 9,386 | 5,972 |
| Research Questions Answered | 5/5 | 5/5 |
| Untagged `[PRE-2025]` Violations | 4 | 1 |
| `[PRE-2025]` False Positives | 0 | 0 |
| Redaction Corruptions | 0 | 0 |
| Meta-Leak Count | 0 | 0 |
| Fabrication Flags | 0 | 0 |
| Duplicate Conflict Sections | False | False |
| Conflicting Evidence Table Present | True | True |
| Round-2 Live Steering Retained | True | True |
| Round-1 Tracked Needles Retained | 5/5 | 5/5 |

## 4. 5-Axis Forensic Scorecard (0-20 per axis, 0-100 total)

| Forensic Axis | Track A (Outside) | Track B (Inside ORBIT) | Winner |
| :--- | ---: | ---: | :--- |
| 1. Plan Coherence & Rule Retention | 16.00 | 18.00 | Track B (Inside ORBIT) |
| 2. Retrieval Depth & Source Diversity | 18.80 | 18.80 | Tie |
| 3. Claim-Evidence & Fact Fidelity | 20.00 | 20.00 | Tie |
| 4. Chaos Resilience & Self-Healing | 14.00 | 20.00 | Track B (Inside ORBIT) |
| 5. Token Economics & Efficiency | 10.00 | 15.69 | Track B (Inside ORBIT) |
| **TOTAL SCORE (/100)** | **78.80** | **92.49** | **Track B (Inside ORBIT)** |

## 5. Discovered Multi-Provider Fleet

| Provider | Model ID | Tier | In $/1M | Out $/1M | Assigned Roles |
| :--- | :--- | :--- | ---: | ---: | :--- |
| nvidia | `nvidia/nemotron-3.5-super-vl-120b-a12b` | premium | $0.300 | $0.900 | pi_architect, author_foundations, adversarial_reviewer_2 |
| nvidia | `nvidia/nemotron-3.5-lightning-30b-a3b` | standard | $0.120 | $0.360 | arxiv_scout |
| nvidia | `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning` | standard | $0.100 | $0.300 | openalex_scout |
| nvidia | `poolside/laguna-xs-2.1` | standard | $0.150 | $0.450 | hn_social_scout |
| nvidia | `qwen/qwen4-35b-a3b` | standard | $0.150 | $0.450 | reddit_social_scout |
| nvidia | `thinkingmachines/inkling-2-mini` | standard | $0.150 | $0.450 | github_miner |
| nvidia | `thinkingmachines/inkling-2-small` | standard | $0.150 | $0.450 | web_investigator |
| groq | `openai/gpt-oss-120b` | premium | $0.150 | $0.600 | quant_synthesizer, author_empirical, adversarial_reviewer_1, editor_latex_lead |
| groq | `qwen/qwen3.8-27b` | standard | $0.120 | $0.360 | backup |
| groq | `openai/gpt-oss-20b` | economy | $0.050 | $0.200 | evidence_extractor, gap_verifier |
| groq | `allam-2-7b` | standard | $0.150 | $0.450 | backup |
