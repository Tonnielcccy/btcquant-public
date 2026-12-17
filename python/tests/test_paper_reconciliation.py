"""Reconnect verification must not turn an incomplete ledger into a new account."""
import sys
import threading
from copy import deepcopy
from decimal import Decimal as D
from types import SimpleNamespace

import pytest

from btcquant import ApiError, PaperBroker
from btcquant.paper_events import PaperEventLedger, verify_complete_snapshot


def complete():
    fills = [dict(sequence=1, order_id="open", timestamp_ms=1000, side="buy", price="100", size="10", fee="0", realized_pnl="0"),
             dict(sequence=2, order_id="close", timestamp_ms=2000, side="sell", price="110", size="11", fee="0", realized_pnl="1")]
    return dict(id="test", unit="USDT", config=dict(inst="BTC-USDT", capital="100"), product=dict(swap=False),
                running=True, tradable=True, now_ms=2000, revision=3, cash="101", position="0", position_cost_usdt="0",
                average_entry="0", fees="0", realized="1", settled_funding="0", equity="101", fills=fills[::-1],
                fill_count=2, fundings=[], orders=[])


def test_complete_ledger_rebuilds_cash_and_does_not_mutate_source():
    snapshot = complete()
    before = deepcopy(snapshot)
    verify_complete_snapshot(snapshot)
    assert snapshot == before


@pytest.mark.parametrize("field,value", [("cash", "102"), ("fees", "1"), ("equity", "102"), ("position_cost_usdt", "1"), ("realized", "2"), ("fill_count", 3)])
def test_changed_or_truncated_ledger_cannot_pass(field, value):
    snapshot = complete()
    snapshot[field] = value
    with pytest.raises(RuntimeError):
        verify_complete_snapshot(snapshot)


def test_full_reconnect_ledger_does_not_replay_fills_before_initial_baseline():
    snapshot = complete()
    snapshot["fills"] = snapshot["fills"][:1]
    ledger = PaperEventLedger(snapshot)
    assert ledger.events(complete()) == []
    assert ledger.cash == D("101")


def test_broker_reconciliation_rejects_account_version_rollback(monkeypatch):
    snapshot = complete()
    monkeypatch.setattr(PaperBroker, "_request", lambda *args: deepcopy(snapshot))
    broker = PaperBroker("test")
    assert broker.reconcile()["cash"] == "101"
    snapshot["revision"] = 2
    with pytest.raises(ApiError, match="版本回退"):
        broker.reconcile()


def test_older_service_can_only_use_a_provably_complete_transport_window(monkeypatch):
    snapshot = complete()
    def request(self, suffix="", payload=None):
        if suffix == "/ledger":
            raise ApiError("模拟服务 HTTP 404：Not Found")
        return deepcopy(snapshot)
    monkeypatch.setattr(PaperBroker, "_request", request)
    broker = PaperBroker("test")
    assert broker.reconcile()["cash"] == "101"
    snapshot["fill_count"] = 201
    with pytest.raises(ApiError, match="窗口已截断"):
        broker.reconcile()


def test_unknown_order_from_restart_is_not_mistaken_for_canceled(monkeypatch):
    snapshot = complete()
    snapshot["orders"] = [dict(request=dict(client_order_id="unconfirmed"), status="unknown")]
    monkeypatch.setattr(PaperBroker, "_request", lambda *args: deepcopy(snapshot))
    broker = PaperBroker("test")
    assert broker.pending
    with pytest.raises(ApiError, match="未确认"):
        broker.reconcile()


def test_socket_disconnect_emits_pause_and_reconciles_before_resuming(monkeypatch):
    snapshot = complete()
    monkeypatch.setattr(PaperBroker, "_request", lambda *args: deepcopy(snapshot))
    broker = PaperBroker("test")
    dropped = threading.Event()
    stop = threading.Event()
    connections = []

    class Socket:
        def recv(self):
            if len(connections) == 1:
                dropped.wait(2)
            else:
                stop.wait(2)
            raise ConnectionResetError("forced connection loss")

        def close(self):
            pass

    def connect(*args, **kwargs):
        connections.append(True)
        return Socket()

    monkeypatch.setitem(sys.modules, "websocket", SimpleNamespace(create_connection=connect))
    stream = broker.snapshots(stop_event=stop, duration=5)
    try:
        assert next(stream)["cash"] == "101"
        dropped.set()
        paused = next(stream)
        assert paused["client_connection"] == "reconciling" and not paused["tradable"]
        assert paused["cash"] == "101"
        resumed = next(stream)
        assert resumed["tradable"] and "client_connection" not in resumed
        assert len(connections) >= 2
    finally:
        stream.close()


def test_invalid_full_ledger_never_overwrites_last_confirmed_account(monkeypatch):
    snapshot = complete()
    monkeypatch.setattr(PaperBroker, "_request", lambda *args: deepcopy(snapshot))
    broker = PaperBroker("test")
    snapshot["cash"] = "102"
    monkeypatch.setitem(sys.modules, "websocket", SimpleNamespace(create_connection=lambda *a, **k: SimpleNamespace(close=lambda: None)))
    stream = broker.snapshots(duration=2)
    try:
        paused = next(stream)
        assert not paused["tradable"] and paused["cash"] == "101"
        with pytest.raises(ApiError, match="核对"):
            broker.buy("10")
    finally:
        stream.close()


def test_historical_http_fallback_cannot_bypass_revision_rollback_check(monkeypatch):
    snapshot = complete()
    monkeypatch.setattr(PaperBroker, "_request", lambda *args: deepcopy(snapshot))
    broker = PaperBroker("test")
    snapshot.update(running=False, revision=2, cash="100")
    def unavailable(*args, **kwargs):
        raise ConnectionResetError("service restarted")
    monkeypatch.setitem(sys.modules, "websocket", SimpleNamespace(create_connection=unavailable))
    with pytest.raises(ApiError, match="版本回退"):
        for _ in broker.snapshots(duration=2):
            pass
    assert broker.cash == D("101")
