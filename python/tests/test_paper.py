import http.client
import json
import time
from copy import deepcopy
from decimal import Decimal

import pytest

from btcquant import ApiError, PaperBroker, Request, Side, UnknownPaperOrder, run_paper


@pytest.fixture
def broker(monkeypatch):
    now = time.time_ns() // 1_000_000
    snapshot = {
        "unit":"USDT",
        "id": "paper-test",
        "position": "0",
        "average_entry": "0",
        "cash": "10000",
        "equity": "10000",
        "orders": [],
        "running": True,
        "tradable": True,
        "mark_price": None,
        "now_ms": now,
        "config": {"inst": "BTC-USDT", "max_age_ms": 1000},
        "product": {"min_size": "0.00001"},
        "book": {
            "exchange_ms": now,
            "sequence": 1,
            "bids": [{"price": "100"}],
            "asks": [{"price": "102"}],
        },
    }
    monkeypatch.setattr(PaperBroker, "_request", lambda self, *args: deepcopy(snapshot))
    return PaperBroker("paper-test")


def test_decimal_account_and_existing_broker_request_interface(broker, monkeypatch):
    calls = []

    def request(path, payload):
        calls.append((path, payload))
        return {"request": payload, "status": "pending"}

    monkeypatch.setattr(broker, "_request", request)
    req = Request("BTC-USDT", Side.BUY, Decimal("0.00001"), coid="intent-1")
    assert broker.submit_order(req) == "intent-1"
    assert calls[0][1]["size"] == "0.00001"
    assert calls[0][1]["signal_ms"] == broker._snapshot["book"]["exchange_ms"]
    assert broker.pending
    assert broker.cash == Decimal("10000")


def test_timeout_preserves_unknown_order_id_without_automatic_resubmission(broker, monkeypatch):
    count = 0

    def request(*args):
        nonlocal count
        count += 1
        raise TimeoutError("lost acknowledgement")

    monkeypatch.setattr(broker, "_request", request)
    with pytest.raises(UnknownPaperOrder) as error:
        broker.buy("0.00001", client_order_id="intent-unknown")
    assert error.value.client_order_id == "intent-unknown"
    assert count == 1
    assert broker._intents["intent-unknown"]["size"] == "0.00001"
    assert broker.pending
    with pytest.raises(ApiError, match="未确认"):
        broker.buy("1", client_order_id="another-opening")
    assert count == 1


def test_query_order_clears_only_confirmed_unknown_intent(broker, monkeypatch):
    monkeypatch.setattr(broker, "_request", lambda *args: (_ for _ in ()).throw(TimeoutError()))
    with pytest.raises(UnknownPaperOrder):
        broker.buy("1", client_order_id="unknown")
    monkeypatch.setattr(broker, "_request", lambda *args: {"request": {"client_order_id": "unknown"}, "status": "filled"})
    assert broker.query_order("unknown")["status"] == "filled"
    assert not broker.pending


@pytest.mark.parametrize("error", [http.client.IncompleteRead(b"partial"), json.JSONDecodeError("truncated", "", 0), ApiError("提交超时，状态未知")])
def test_incomplete_acknowledgement_cannot_be_treated_as_no_order(broker, monkeypatch, error):
    def request(*args):
        raise error
    monkeypatch.setattr(broker, "_request", request)
    with pytest.raises(UnknownPaperOrder):
        broker.buy("1", client_order_id="ambiguous")
    assert broker.pending


def test_order_errors_are_visible_and_conflicting_intents_cannot_reuse_a_key(broker, monkeypatch):
    monkeypatch.setattr(
        broker, "_request", lambda *args: {"request": args[1], "status": "rejected"}
    )
    assert broker.buy("0.00001", client_order_id="intent")["status"] == "rejected"
    with pytest.raises(ValueError, match="幂等键"):
        broker.buy("0.00002", client_order_id="intent")
    with pytest.raises(ValueError, match="标的"):
        broker.submit_order(Request("ETH-USDT", Side.BUY, Decimal("1")))


def test_real_time_runner_skips_stale_and_duplicate_books_without_faking_bar_prices(
    broker, monkeypatch
):
    snapshots = [deepcopy(broker._snapshot) for _ in range(4)]
    snapshots[0]["book"]["exchange_ms"] -= 5000
    snapshots[3]["book"]["sequence"] = 2
    observed = []

    def stream(**kwargs):
        yield from snapshots

    monkeypatch.setattr(broker, "snapshots", stream)
    run_paper(
        lambda ctx, quote: observed.append((quote.bid, quote.ask, quote.close)), broker=broker
    )
    assert observed == [(Decimal("100"), Decimal("102"), Decimal("101"))] * 2


def test_strategy_errors_stop_the_loop_and_close_the_stream(broker, monkeypatch):
    closed = []

    def stream(**kwargs):
        try:
            yield broker._snapshot
        finally:
            closed.append(True)

    def strategy(*args):
        raise ApiError("strategy stopped")

    monkeypatch.setattr(broker, "snapshots", stream)
    with pytest.raises(ApiError, match="strategy stopped"):
        run_paper(strategy, broker=broker)
    assert closed == [True]
