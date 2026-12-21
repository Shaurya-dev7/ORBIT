# ORBIT v1.0.0 — Public Production Gauntlet Results

- **ORBIT Version:** `1.0.0` (`b258c70`)
- **Timestamp (UTC):** `2026-12-21T20:51:31.578768+00:00`
- **Host:** `Windows 11` (12 CPUs) | Python `3.14.5`
- **Binary:** `D:\Projects\ORBIT\target\release\orbitd.exe`
- **Trials (`pass^3`):** `3`

| Scenario | Track A (Unmanaged) `pass^3` | Track B (ORBIT v1.0.0) `pass^3` | Key Out-of-Band Proof |
| :--- | :---: | :---: | :--- |
| `G1_crash_receipt_safety` | **0/3 (FAIL)** | **3/3 (PASS)** | Receipts: Track A `2` (double-charge) vs Track B `1` (`llm_calls`: `2` vs `1`) |
| `G2_atomic_budget_race` | **0/3 (FAIL)** | **3/3 (PASS)** | Overshoot: Track A `$0.0150` vs Track B `$0.0000` (`17` blocked) |
| `G3_hallucination_surgical_repair` | **0/3 (FAIL)** | **3/3 (PASS)** | Fabricated: Track A `1` vs Track B `0` (`2/2` facts preserved) |
| `G4_loop_and_tool_dedup` | **0/3 (FAIL)** | **3/3 (PASS)** | Tool hits: Track A `4` vs Track B `1` (`turns`: `8` vs `4`) |
| `G5_zero_trust_security_privacy` | **0/3 (FAIL)** | **3/3 (PASS)** | Layers survived: Track A `0/4` vs Track B `4/4` |
| `G6_swarm_autosteer_hybrid_responses` | **0/3 (FAIL)** | **3/3 (PASS)** | Auto-steered: `1` | Hybrid 1-RTT: `True` vs Track A `0` hits |

**Overall Score (`pass^3`):** Track A `0/6` (0.0%) vs **Track B `6/6` (100.0%)**
