"""Exact AEGIS-CORE shared deliverable contract & clean code/markdown extraction helpers."""

from __future__ import annotations

import re

REQUIRED_DELIVERABLES: tuple[str, ...] = (
    "ledger_engine.py",
    "fraud_detector.py",
    "concurrency_guard.py",
    "storage_schema.sql",
    "test_aegis_core.py",
    "security_audit.md",
    "RELEASE_SPEC.md",
)

CORE_MODULE_CONTRACT = """
STRICT PYTHON / SQLITE INTERFACE CONTRACT FOR AEGIS-CORE:
All modules MUST use only Python 3.11+ standard library (and sqlite3 / hashlib / threading / math / dataclasses) so tests run in any clean environment.

1. `ledger_engine.py`:
   - Export `class LedgerError(ValueError):` (or ValueError subclass) and `class LedgerEngine:`.
   - `create_account(self, account_id: str, currency: str, initial_minor_units: int = 0) -> dict`:
     * Rejects non-int / bool `initial_minor_units` (`isinstance(val, bool) or not isinstance(val, int)`), negative balances, empty `account_id`, invalid 3-letter uppercase ISO currency, or duplicate `account_id`.
     * Returns `{"account_id": str, "currency": str, "balance_minor_units": int}`.
   - `transfer(self, idempotency_key: str, from_account: str, to_account: str, amount_minor_units: int, currency: str) -> dict`:
     * Rejects float/bool/non-int or `amount_minor_units <= 0`.
     * Rejects unknown accounts, self-transfer (`from_account == to_account`), currency mismatch on either account or requested currency.
     * Deduplicates exact `idempotency_key` + matching `(from_account, to_account, amount_minor_units, currency)` replay without double-charging (returns original receipt dict).
     * Rejects same `idempotency_key` reused with different payload parameters (`LedgerError` / `ValueError`).
     * Rejects overdraft (`from_balance < amount_minor_units`).
     * Debits `from_account`, credits `to_account` atomically so total sum per currency stays invariant, appends debit+credit double-entry records to audit log.
     * Returns receipt dict with keys: `tx_id`, `idempotency_key`, `from_account`, `to_account`, `amount_minor_units`, `currency`, `from_balance_after`, `to_balance_after`, `replayed` (bool).
   - `get_balance(self, account_id: str) -> int` (raises KeyError/ValueError if unknown).
   - `get_audit_log(self) -> list[dict]` (returns list of double-entry debit/credit entry dicts).

2. `fraud_detector.py`:
   - Export `class FraudDetector:`.
   - `__init__(self, *, velocity_window_sec: float = 60.0, velocity_max_count: int = 4, high_amount_minor_units: int = 500_000, impossible_travel_window_sec: float = 1800.0)`
   - `evaluate(self, account_id: str, amount_minor_units: int, currency: str, country: str, timestamp_sec: float) -> dict`:
     * Tracks deterministic sliding-window per-account history (`timestamp_sec`, `country`, `amount_minor_units`).
     * Detects:
       (a) sliding-window velocity spike (`>= velocity_max_count` prior txns inside `velocity_window_sec` -> adds risk + `"velocity_spike"` reason)
       (b) impossible-travel country flip (country differs from prior country within `impossible_travel_window_sec` -> adds high risk + `"impossible_travel"` reason)
       (c) high-amount anomaly (`amount_minor_units >= high_amount_minor_units` -> adds risk + `"high_amount"` reason).
     * Clamps `risk_score` to `0..100` (`int`).
     * Decision thresholds: `risk_score >= 70 -> "BLOCK"`, `risk_score >= 35 -> "REVIEW"`, else `"ALLOW"`.
     * Returns `{"decision": decision, "risk_score": int_score, "reasons": list_of_str}`.

3. `concurrency_guard.py`:
   - Export `class VersionConflictError(RuntimeError):` and `class OptimisticVersionStore:`.
   - `OptimisticVersionStore.put(self, key: str, value: dict, expected_version: int) -> int`:
     * Rejects mismatched `expected_version` (when missing, requires `expected_version == 0`; when existing at `v`, requires `expected_version == v`), raising `VersionConflictError`.
     * Stores deep copy of `value` and increments version monotonically (`new_version = current_version + 1`), returning `new_version`.
   - `OptimisticVersionStore.get(self, key: str) -> tuple[int, dict] | None`: returns `(version, copy_of_value)` or `None`.
   - Export `compute_backoff_seconds(attempt: int, base_sec: float = 0.5, max_sec: float = 30.0, jitter_ratio: float = 0.0) -> float`:
     * Rejects negative `attempt` or `max_sec <= 0` cleanly; computes exponential backoff capped strictly within `[0.0, max_sec]`.

4. `storage_schema.sql`:
   - Valid executable SQLite DDL defining `accounts`, `ledger_entries`, and `idempotency_keys` tables with `PRIMARY KEY`, `CHECK` constraints (`balance_minor_units >= 0`, `amount_minor_units > 0`, `direction IN ('debit', 'credit')`, etc.), and `FOREIGN KEY` constraints referencing `accounts(account_id)`.
""".strip()


def strip_code_fences(raw: str, lang_hint: str = "python") -> str:
    """Extracts clean code/SQL/markdown from reasoning-model replies (handles <think> & fences)."""
    s = raw.strip()
    s = re.sub(r"(?is)<think>.*?</think>", "", s).strip()
    fence_pattern = re.compile(
        rf"```(?:{re.escape(lang_hint)}|py|python|sql|markdown|md)?\s*\n(.*?)```",
        re.DOTALL | re.IGNORECASE,
    )
    matches = fence_pattern.findall(s)
    if matches:
        # Pick the longest fenced block (most complete module/SQL)
        return max(matches, key=len).strip() + "\n"
    if s.startswith("```"):
        lines = s.splitlines()
        if len(lines) >= 2 and lines[-1].strip().startswith("```"):
            return "\n".join(lines[1:-1]).strip() + "\n"
    return s + ("\n" if not s.endswith("\n") else "")
