"""Lost WS closes can be recovered for indicators, without overdue orders."""

import json
import queue
import sys
import threading
from datetime import datetime, timedelta, timezone
from types import SimpleNamespace

from test_paper_runner import FakeBroker

from btcquant import OrderStatus, Strategy
from btcquant.paper_runner import ClosedBars, from_bar_dto, recover_closed_minutes, run_strategy

T = datetime(2026, 12, 1, 12, tzinfo=timezone.utc)
MINUTE = timedelta(minutes=1)


def dto(at, closed=True):
    return dict(ts=int(at.timestamp()), o="100", h="101", l="99", c="100", v="1", closed=closed)


def test_recovery_uses_collected_closed_rows_in_timestamp_order_only():
    class Api:
        def candles(self, inst, tf, limit, **kwargs):
            assert (inst, tf, limit) == ("BTC-USDT", "1m", 2)
            assert kwargs == {"end": int(T.timestamp()), "require_collected": True}
            return [dto(T), dto(T - MINUTE), dto(T - 2 * MINUTE), dto(T - 3 * MINUTE)]

    recovered = recover_closed_minutes(Api(), "BTC-USDT", T - 3 * MINUTE, T)
    assert [b.ts for b in recovered] == [T - 2 * MINUTE, T - MINUTE]


def test_recovery_never_fabricates_an_unavailable_or_unclosed_minute():
    class Api:
        def candles(self, *args, **kwargs):
            return [dto(T - MINUTE, closed=False)]

    assert recover_closed_minutes(Api(), "BTC-USDT", T - 2 * MINUTE, T) == []
    assert recover_closed_minutes(Api(), "BTC-USDT", T - 100 * MINUTE, T) == []


def test_short_ws_timeout_keeps_the_subscription_and_receives_next_close(monkeypatch):
    feed = ClosedBars.__new__(ClosedBars)
    feed.url, feed.inst = "ws://127.0.0.1/ws", "BTC-USDT"
    feed.events, feed.stop, feed.ready = queue.Queue(), threading.Event(), threading.Event()
    feed.error, feed.reconnects = None, 0
    connections = []
    timeout = type("WebSocketTimeoutException", (Exception,), {})

    class Socket:
        calls = 0

        def recv(self):
            self.calls += 1
            if self.calls == 1:
                raise timeout("short silence")
            feed.stop.set()
            return json.dumps(dict(type="candle", inst=feed.inst, bar=dto(T)))

        def close(self):
            pass

    def connect(*args, **kwargs):
        connections.append(1)
        return Socket()

    monkeypatch.setitem(
        sys.modules,
        "websocket",
        SimpleNamespace(create_connection=connect, WebSocketTimeoutException=timeout),
    )
    feed._read()
    assert len(connections) == 1 and feed.reconnects == 0
    assert feed.events.get_nowait().ts == T


def test_recovered_minute_updates_strategy_but_only_fresh_minute_can_order(tmp_path, monkeypatch):
    old, missing, fresh = (dto(T - n * MINUTE) for n in (3, 2, 1))

    class Api:
        def __init__(self, *args, **kwargs):
            pass

        def candles(self, *args, **kwargs):
            return [missing] if kwargs.get("require_collected") else [old]

    class Feed:
        def __init__(self, broker):
            self.ready = threading.Event()
            self.ready.set()
            self.events = queue.Queue()
            self.events.put(from_bar_dto(fresh))
            self.error = None

        def close(self):
            pass

    class Observer(Strategy):
        def __init__(self):
            self.seen, self.statuses = [], []

        def on_bar(self, ctx, bar):
            self.seen.append(bar.ts)
            self.statuses.append(ctx.submit("BTC-USDT", "buy", 1).status)

    monkeypatch.setattr("btcquant.paper_runner.ApiClient", Api)
    monkeypatch.setattr("btcquant.paper_runner.ClosedBars", Feed)
    monkeypatch.setattr(
        "btcquant.paper_runner.time.time_ns", lambda: int(T.timestamp() * 1e9) + 100_000_000
    )
    observer = Observer()
    broker = FakeBroker(now_ms=int(T.timestamp() * 1000) + 100)
    outcome = run_strategy(
        tmp_path / "entry.py",
        tmp_path / "run",
        broker=broker,
        options={"event_mode": "bar", "timeframe": "1m", "warmup": 1},
        strategy_override=(observer, {}),
    )
    assert observer.seen == [T - n * MINUTE for n in (3, 2, 1)]
    assert observer.statuses == [OrderStatus.REJECTED, OrderStatus.REJECTED, OrderStatus.PENDING]
    assert len(broker.requests) == 1
    assert outcome["summary"]["callbacks"] == 2
    assert outcome["gaps"] == []
