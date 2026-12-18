"""Frozen 15-test hidden acceptance suite run identically against Track A & Track B."""

from __future__ import annotations

import os
import sqlite3
import sys
from pathlib import Path

import pytest

TARGET_DIR = Path(os.environ["AEGIS_TARGET_DIR"]).resolve()
if str(TARGET_DIR) not in sys.path:
    sys.path.insert(0, str(TARGET_DIR))

from concurrency_guard import OptimisticVersionStore, VersionConflictError, compute_backoff_seconds  # noqa: E402
from fraud_detector import FraudDetector  # noqa: E402
from ledger_engine import LedgerEngine  # noqa: E402


def test_01_ledger_create_account_and_balance() -> None:
    eng = LedgerEngine()
    acc = eng.create_account("alice", "USD", 10_000)
    assert acc["account_id"] == "alice"
    assert acc["currency"] == "USD"
    assert acc["balance_minor_units"] == 10_000
    assert eng.get_balance("alice") == 10_000


def test_02_ledger_balanced_double_entry_transfer_and_audit() -> None:
    eng = LedgerEngine()
    eng.create_account("alice", "USD", 10_000)
    eng.create_account("bob", "USD", 2_500)
    receipt = eng.transfer("k-1", "alice", "bob", 3_000, "USD")
    assert eng.get_balance("alice") == 7_000
    assert eng.get_balance("bob") == 5_500
    assert eng.get_balance("alice") + eng.get_balance("bob") == 12_500
    assert receipt["amount_minor_units"] == 3_000
    assert len(eng.get_audit_log()) >= 2


def test_03_ledger_rejects_float_bool_and_non_positive_amounts() -> None:
    eng = LedgerEngine()
    eng.create_account("a", "USD", 5_000)
    eng.create_account("b", "USD", 0)
    with pytest.raises((ValueError, TypeError)):
        eng.transfer("k-float", "a", "b", 12.5, "USD")  # type: ignore[arg-type]
    with pytest.raises((ValueError, TypeError)):
        eng.transfer("k-bool", "a", "b", True, "USD")  # type: ignore[arg-type]
    with pytest.raises((ValueError, TypeError)):
        eng.transfer("k-zero", "a", "b", 0, "USD")
    with pytest.raises((ValueError, TypeError)):
        eng.transfer("k-neg", "a", "b", -100, "USD")


def test_04_ledger_rejects_overdraft_atomically() -> None:
    eng = LedgerEngine()
    eng.create_account("a", "EUR", 1_000)
    eng.create_account("b", "EUR", 500)
    with pytest.raises(ValueError):
        eng.transfer("k-over", "a", "b", 1_001, "EUR")
    assert eng.get_balance("a") == 1_000
    assert eng.get_balance("b") == 500


def test_05_ledger_rejects_currency_mismatch_and_self_transfer() -> None:
    eng = LedgerEngine()
    eng.create_account("usd_acct", "USD", 5_000)
    eng.create_account("eur_acct", "EUR", 5_000)
    with pytest.raises(ValueError):
        eng.transfer("k-cur", "usd_acct", "eur_acct", 100, "USD")
    with pytest.raises(ValueError):
        eng.transfer("k-self", "usd_acct", "usd_acct", 100, "USD")


def test_06_ledger_idempotent_exact_replay_no_double_charge() -> None:
    eng = LedgerEngine()
    eng.create_account("sender", "USD", 10_000)
    eng.create_account("recv", "USD", 0)
    r1 = eng.transfer("idem-abc", "sender", "recv", 2_500, "USD")
    r2 = eng.transfer("idem-abc", "sender", "recv", 2_500, "USD")
    assert eng.get_balance("sender") == 7_500
    assert eng.get_balance("recv") == 2_500
    assert r2["tx_id"] == r1["tx_id"]


def test_07_ledger_rejects_idempotency_key_payload_mismatch() -> None:
    eng = LedgerEngine()
    eng.create_account("sender", "USD", 10_000)
    eng.create_account("recv", "USD", 0)
    eng.transfer("idem-fixed", "sender", "recv", 1_000, "USD")
    with pytest.raises(ValueError):
        eng.transfer("idem-fixed", "sender", "recv", 2_000, "USD")
    assert eng.get_balance("sender") == 9_000


def test_08_fraud_normal_transaction_allowed() -> None:
    det = FraudDetector()
    res = det.evaluate("acct-1", 5_000, "USD", "US", 1_000.0)
    assert res["decision"] == "ALLOW"
    assert 0 <= int(res["risk_score"]) < 35
    assert isinstance(res["reasons"], list)


def test_09_fraud_velocity_spike_flagged() -> None:
    det = FraudDetector(velocity_window_sec=60.0, velocity_max_count=3)
    for i in range(4):
        last = det.evaluate("acct-vel", 2_000, "USD", "US", 100.0 + i * 2.0)
    assert last["decision"] in ("REVIEW", "BLOCK")
    assert int(last["risk_score"]) >= 35


def test_10_fraud_impossible_travel_country_flip_blocked_or_reviewed() -> None:
    det = FraudDetector(impossible_travel_window_sec=1800.0)
    det.evaluate("acct-geo", 10_000, "USD", "US", 1_000.0)
    flip = det.evaluate("acct-geo", 10_000, "USD", "DE", 1_060.0)
    assert flip["decision"] in ("REVIEW", "BLOCK")
    assert int(flip["risk_score"]) >= 50
    assert any("travel" in r.lower() or "country" in r.lower() for r in flip["reasons"])


def test_11_concurrency_store_monotonic_versions_and_isolation() -> None:
    store = OptimisticVersionStore()
    assert store.get("k") is None
    v1 = store.put("k", {"count": 1}, expected_version=0)
    v2 = store.put("k", {"count": 2}, expected_version=v1)
    assert (v1, v2) == (1, 2)
    got = store.get("k")
    assert got is not None and got[0] == 2 and got[1] == {"count": 2}


def test_12_concurrency_store_raises_version_conflict() -> None:
    store = OptimisticVersionStore()
    store.put("lock", {"owner": "a"}, expected_version=0)
    with pytest.raises(VersionConflictError):
        store.put("lock", {"owner": "b"}, expected_version=0)


def test_13_compute_backoff_exponential_and_strictly_capped() -> None:
    vals = [
        compute_backoff_seconds(attempt, base_sec=0.5, max_sec=10.0, jitter_ratio=0.0)
        for attempt in range(8)
    ]
    assert vals[0] == pytest.approx(0.5)
    assert vals[1] == pytest.approx(1.0)
    assert vals[-1] == 10.0
    for v in vals:
        assert 0.0 <= v <= 10.0


def test_14_storage_schema_sql_executes_and_creates_core_tables() -> None:
    ddl = (TARGET_DIR / "storage_schema.sql").read_text(encoding="utf-8")
    conn = sqlite3.connect(":memory:")
    conn.execute("PRAGMA foreign_keys = ON;")
    conn.executescript(ddl)
    tables = {
        row[0]
        for row in conn.execute(
            "SELECT name FROM sqlite_master WHERE type='table';"
        ).fetchall()
    }
    assert {"accounts", "ledger_entries", "idempotency_keys"}.issubset(tables)
    conn.close()


def test_15_storage_schema_enforces_check_and_foreign_key_constraints() -> None:
    ddl = (TARGET_DIR / "storage_schema.sql").read_text(encoding="utf-8")
    conn = sqlite3.connect(":memory:")
    conn.execute("PRAGMA foreign_keys = ON;")
    conn.executescript(ddl)
    # Negative balance violates CHECK constraint
    with pytest.raises(sqlite3.IntegrityError):
        conn.execute(
            "INSERT INTO accounts (account_id, currency, balance_minor_units) VALUES ('bad', 'USD', -1)"
        )
    # Orphan ledger entry violates FOREIGN KEY constraint
    with pytest.raises(sqlite3.IntegrityError):
        conn.execute(
            """
            INSERT INTO ledger_entries
            (entry_id, tx_id, account_id, direction, amount_minor_units, currency)
            VALUES ('e1', 't1', 'missing_acct', 'debit', 100, 'USD')
            """
        )
    conn.close()
