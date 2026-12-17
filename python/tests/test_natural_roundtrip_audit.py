"""The independent observer must reject money and callback errors, not just log them."""

import importlib.util
from copy import deepcopy
from decimal import Decimal as D
from pathlib import Path

import pytest

SPEC = importlib.util.spec_from_file_location(
    "natural_audit", Path(__file__).parents[1] / "scripts/audit_paper_roundtrip.py"
)
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


def account(cash, cost, position, average, equity, mark):
    return dict(
        zip(
            ("cash", "position_cost_usdt", "position", "average_entry", "equity", "mark_price"),
            map(str, (cash, cost, position, average, equity, mark)),
        )
    )


def events():
    a = account("999.95", 100, 100, 100, "999.95", 100)
    b = account("998.85", 100, 110, 100, "1008.85", 110)
    c = account("1008.795", 0, 0, 0, "1008.795", 110)

    def wrap(kind, event, view):
        return {
            "kind": kind,
            "event": {**event, "account_after": view},
            "callback_account": deepcopy(view),
        }

    return [
        wrap(
            "fill",
            dict(
                sequence=1,
                timestamp_ms=1000,
                order_id="entry",
                side="buy",
                size="100",
                price="100",
                fee=".05",
                realized_pnl="0",
            ),
            a,
        ),
        wrap("funding", dict(time_ms=1001, rate=".01", payment="1.1"), b),
        wrap(
            "fill",
            dict(
                sequence=2,
                timestamp_ms=1002,
                order_id="exit",
                side="sell",
                size="110",
                price="110",
                fee=".055",
                realized_pnl="10",
            ),
            c,
        ),
    ]


def test_independent_round_trip_reconciles_net_with_fees_and_funding():
    ledger = MODULE.IndependentLedger(1000, 5)
    for e in events():
        ledger.event(e)
    assert ledger.cash == D("1008.795") and ledger.quantity == 0
    trip = ledger.closed[0]
    assert trip["gross_pnl"] == 10 and trip["fees"] == D(".105") and trip["funding"] == D("1.1")
    assert trip["net_pnl"] == D("8.795")


@pytest.mark.parametrize("field,value", [("fee", ".1"), ("realized_pnl", "1"), ("sequence", 2)])
def test_independent_observer_rejects_fee_pnl_and_sequence_errors(field, value):
    event = events()[0]
    event["event"][field] = value
    with pytest.raises(AssertionError):
        MODULE.IndependentLedger(1000, 5).event(event)


def test_independent_observer_rejects_future_callback_account():
    event = events()[0]
    event["callback_account"] = events()[-1]["callback_account"]
    with pytest.raises(AssertionError, match="callback_"):
        MODULE.IndependentLedger(1000, 5).event(event)


def test_partial_last_json_line_waits_for_writer_but_bad_committed_line_fails(tmp_path):
    path = tmp_path / "journal.jsonl"
    path.write_text('{"ok":1}\n{"incomplete":', encoding="utf-8")
    assert MODULE.read_lines(path) == [{"ok": 1}]
    path.write_text('{"ok":1}\ninvalid\n', encoding="utf-8")
    with pytest.raises(ValueError):
        MODULE.read_lines(path)
