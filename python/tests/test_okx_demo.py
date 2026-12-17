"""Exchange accounting must remain authoritative and isolated from local paper replay."""

import json
from copy import deepcopy
from decimal import Decimal as D

import pytest

from btcquant.broker import Order, OrderStatus, OrderType, Side
from btcquant.paper import PaperBroker
from btcquant.paper_events import ExchangeEventLedger, verify_complete_snapshot
from btcquant.paper_runner import apply_order


def snapshot():
    return dict(
        id="paper-test-okx",
        unit="USDT",
        config={"inst": "BTC-USDT-SWAP", "execution": "okx_demo"},
        cash="12344.3",
        equity="12345",
        unrealized="0.7",
        position="7.7",
        position_cost_usdt="7",
        average_entry="100",
        mark_price="110",
        fills=[],
        fundings=[],
        fill_count=0,
        now_ms=1000,
        running=True,
        exchange={"source": "okx_demo", "synced_ms": 1000},
    )


def fill(seq, pnl):
    return dict(
        sequence=seq,
        order_id=f"o{seq}",
        timestamp_ms=1000,
        side="buy",
        price="100",
        size="10",
        fee="0.01",
        realized_pnl=pnl,
    )


def test_exchange_account_is_not_recomputed_from_local_simulation_assumptions():
    state = snapshot()
    verify_complete_snapshot(state)
    ledger = ExchangeEventLedger(state)
    state.update(fills=[fill(2, "0.3"), fill(1, "0")], fill_count=2)
    events = ledger.events(state)
    assert [raw["sequence"] for _, raw in events] == [1, 2]
    assert ledger.apply(*events[0])[0]["equity"] == D("12345")
    assert ledger.apply(*events[1])[1] == D("0.3")
    assert ledger.events(state) == []
    verify_complete_snapshot(state)


def test_exchange_reconciliation_rejects_missing_fills_and_stale_balances():
    state = snapshot()
    state["fill_count"] = 2
    state["fills"] = [fill(2, "0")]
    with pytest.raises(RuntimeError, match="序列"):
        verify_complete_snapshot(state)
    state.update(fill_count=0, fills=[], now_ms=6001)
    with pytest.raises(RuntimeError, match="过期"):
        verify_complete_snapshot(state)
    state["running"] = False
    verify_complete_snapshot(state)


def test_unknown_exchange_order_pauses_without_assuming_rejection():
    order = Order("o", "BTC-USDT-SWAP", Side.BUY, D(10), OrderType.MARKET)
    raw = dict(status="unknown", filled="0", average="0", reason="等待查单")
    apply_order(order, raw, allow_unknown=True)
    assert order.status == OrderStatus.PENDING
    with pytest.raises(RuntimeError, match="未确认"):
        apply_order(order, raw)


def test_create_propagates_selected_backend_without_sending_credentials(monkeypatch):
    state = snapshot()
    calls = []

    class Response:
        def __enter__(self):
            return self

        def __exit__(self, *args):
            pass

        def read(self):
            return json.dumps(state).encode()

    class Opener:
        def open(self, request, timeout):
            calls.append((request, timeout))
            return Response()

    monkeypatch.setattr("urllib.request.build_opener", lambda *args: Opener())
    monkeypatch.setattr(PaperBroker, "_request", lambda *args: deepcopy(state))
    monkeypatch.setenv("BTCQUANT_EXECUTION", "okx_demo")
    broker = PaperBroker.create("BTC-USDT-SWAP")
    payload = json.loads(calls[0][0].data)
    assert payload["execution"] == "okx_demo"
    assert not any(key in payload for key in ("key", "secret", "passphrase"))
    assert broker.timeout == 15
    state["config"]["execution"] = "local"
    PaperBroker.create("BTC-USDT-SWAP", execution="local")
    assert json.loads(calls[1][0].data)["execution"] == "local"
    assert calls[1][1] >= 45  # Local creation must outlast catalog + tier lookups.


def test_older_service_cannot_silently_run_demo_selection_in_local_simulator(monkeypatch):
    from btcquant.api import ApiError

    state = snapshot()
    state["config"].pop("execution")
    state.pop("exchange")
    paths = []

    class Response:
        def __enter__(self):
            return self

        def __exit__(self, *args):
            pass

        def read(self):
            return json.dumps(state).encode()

    class Opener:
        def open(self, request, timeout):
            paths.append(request.full_url)
            return Response()

    monkeypatch.setattr("urllib.request.build_opener", lambda *args: Opener())
    with pytest.raises(ApiError, match="执行环境不匹配"):
        PaperBroker.create("BTC-USDT-SWAP", execution="okx_demo")
    assert paths[-1].endswith("/stop")
