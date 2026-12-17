"""Paper events must expose their own committed account, including batched fills."""

import json
import queue
import threading
from copy import deepcopy
from datetime import datetime, timedelta, timezone
from decimal import Decimal as D
from pathlib import Path

import pytest
from test_paper_runner import FakeBroker

from btcquant import Strategy
from btcquant.paper_events import PaperEventLedger
from btcquant.paper_runner import run_strategy

UTC = timezone.utc


def initial():
    return dict(
        config={"inst": "BTC-USDT-SWAP"},
        cash="10000",
        position="0",
        position_cost_usdt="0",
        average_entry="0",
        fills=[],
        fundings=[],
        fill_count=0,
    )


def account(cash, cost, price, avg):
    position = D(cost) * D(price) / D(avg) if D(avg) else D(0)
    return dict(
        cash=str(cash),
        position_cost_usdt=str(cost),
        position=str(position),
        average_entry=str(avg),
        mark_price=str(price),
        equity=str(D(cash) + position - D(cost)),
    )


def fill(seq, ts, side, size, price, fee, view=None):
    return dict(
        sequence=seq,
        timestamp_ms=ts,
        order_id=f"o{seq}",
        side=side,
        size=str(size),
        price=str(price),
        fee=str(fee),
        account_after=view,
    )


def batch(at):
    a = fill(1, at, "buy", 100, 100, ".05", account("9999.95", 100, 100, 100))
    f = dict(
        time_ms=at + 1, rate=".01", payment="1", account_after=account("9998.95", 100, 110, 100)
    )
    b = fill(2, at + 2, "sell", 110, 110, ".055", account("10008.895", 0, 110, 0))
    return {**initial(), "fills": [b, a], "fundings": [f], "fill_count": 2}


def test_fill_and_funding_are_merged_in_event_order_with_exact_account_views():
    ledger = PaperEventLedger(initial())
    views = [(kind, ledger.apply(kind, raw)[0]) for kind, raw in ledger.events(batch(1000))]
    assert [k for k, _ in views] == ["fill", "funding", "fill"]
    assert [v["cash"] for _, v in views] == [D("9999.95"), D("9998.95"), D("10008.895")]
    assert [v["position"] for _, v in views] == [100, 110, 0]
    assert ledger.events(batch(1000)) == []
    assert ledger.approximations == 0


def test_identical_price_size_and_time_different_sequences_are_distinct_fills():
    rows = [fill(1, 1000, "buy", 1, 100, ".0005"), fill(2, 1000, "buy", 1, 100, ".0005")]
    rows[1]["order_id"] = rows[0]["order_id"]
    ledger = PaperEventLedger(initial())
    snapshot = {**initial(), "fills": rows[::-1], "fill_count": 2}
    assert len(ledger.events(snapshot)) == 2
    assert ledger.events(snapshot) == []


@pytest.mark.parametrize("rows,count", [([fill(2, 1000, "buy", 1, 100, 0)], 2), ([], 1)])
def test_missing_or_truncated_fills_fail_before_new_orders(rows, count):
    ledger = PaperEventLedger(initial())
    with pytest.raises(RuntimeError, match="缺失|截断"):
        ledger.events({**initial(), "fills": rows, "fill_count": count})


def test_attaching_to_existing_account_does_not_replay_its_old_fills():
    snapshot = batch(1000)
    snapshot.update(cash="10008.895", position="0", position_cost_usdt="0", average_entry="0")
    ledger = PaperEventLedger(snapshot)
    assert ledger.events(snapshot) == []
    assert ledger.cash == D("10008.895")


def test_server_account_mismatch_is_reported_instead_of_continuing():
    ledger = PaperEventLedger(initial())
    event = batch(1000)["fills"][-1]
    event["account_after"]["cash"] = "10001"
    with pytest.raises(RuntimeError, match="cash"):
        ledger.apply("fill", event)


def test_runner_callbacks_observe_each_fill_not_the_final_batch_account(tmp_path):
    class Observer(Strategy):
        def __init__(self):
            self.seen = []

        def on_fill(self, ctx, f):
            self.seen.append(("fill", ctx.cash, ctx.position("BTC-USDT-SWAP").sz))

        def on_funding(self, ctx, rate, paid):
            self.seen.append(("funding", ctx.cash, ctx.position("BTC-USDT-SWAP").sz))

        def on_quote(self, ctx, quote):
            pass

    class BatchBroker(FakeBroker):
        def snapshots(self, **kwargs):
            s = deepcopy(self._snapshot)
            config = s["config"]
            s.update(batch(self.now_ms - 10))
            s["config"] = config
            s.update(running=False, cash="10008.895", equity="10008.895", book=None)
            self._snapshot = s
            yield s

    broker = BatchBroker()
    broker._snapshot["config"]["inst"] = "BTC-USDT-SWAP"
    observer = Observer()
    outcome = run_strategy(
        tmp_path / "entry.py",
        tmp_path / "run",
        broker=broker,
        options={"event_mode": "quote"},
        strategy_override=(observer, {}),
    )
    assert observer.seen == [
        ("fill", D("9999.95"), D(100)),
        ("funding", D("9998.95"), D(110)),
        ("fill", D("10008.895"), D(0)),
    ]
    assert len(outcome["fills"]) == 2 and broker.stopped
    events = json.loads((tmp_path / "run/trades.json").read_text(encoding="utf-8"))
    assert not (tmp_path / "run/events.jsonl").exists()
    assert [v["kind"] for v in events] == ["fill", "funding", "fill"]


def test_startup_minute_race_is_delivered_once_and_uses_bar_timestamp(tmp_path, monkeypatch):
    end = datetime(2026, 12, 1, 12, 0, tzinfo=UTC)

    def dto(ts):
        return dict(ts=int(ts.timestamp()), o="100", h="100", l="100", c="100", v="1", closed=True)

    previous, new = dto(end - timedelta(minutes=2)), dto(end - timedelta(minutes=1))

    class Api:
        def __init__(self, *args, **kwargs):
            self.calls = 0

        def candles(self, *args):
            self.calls += 1
            return [previous] if self.calls == 1 else [previous, new]

    class Feed:
        def __init__(self, broker):
            from btcquant.paper_runner import from_bar_dto

            self.ready = threading.Event()
            self.ready.set()
            self.events = queue.Queue()
            self.events.put(from_bar_dto(new))
            self.error = None

        def close(self):
            pass

    class Observer(Strategy):
        def __init__(self):
            self.times = []

        def on_bar(self, ctx, b):
            self.times.append((ctx.now, b.ts))

    monkeypatch.setattr("btcquant.paper_runner.ApiClient", Api)
    monkeypatch.setattr("btcquant.paper_runner.ClosedBars", Feed)
    monkeypatch.setattr(
        "btcquant.paper_runner.time.time_ns", lambda: int(end.timestamp() * 1e9) + 100_000_000
    )
    broker = FakeBroker(now_ms=int(end.timestamp() * 1000) + 100)
    observer = Observer()
    outcome = run_strategy(
        tmp_path / "entry.py",
        tmp_path / "run",
        broker=broker,
        options={"event_mode": "bar", "timeframe": "1m", "warmup": 1},
        strategy_override=(observer, {}),
    )
    assert len(observer.times) == 2
    assert all(a == b for a, b in observer.times)
    assert outcome["summary"]["callbacks"] == 1


@pytest.mark.parametrize("resume_ms,expected_orders", [(600, 1), (1500, 0)])
def test_live_bar_waits_for_recovery_within_original_signal_window(
    tmp_path, monkeypatch, resume_ms, expected_orders
):
    end = datetime(2026, 12, 1, 12, 0, tzinfo=UTC)
    end_ms = int(end.timestamp() * 1000)

    def dto(ts):
        return dict(ts=int(ts.timestamp()), o="100", h="100", l="100", c="100", v="1", closed=True)

    previous, new = dto(end - timedelta(minutes=2)), dto(end - timedelta(minutes=1))

    class Api:
        def __init__(self, *args, **kwargs):
            self.calls = 0

        def candles(self, *args):
            self.calls += 1
            return [previous] if self.calls == 1 else [previous, new]

    class Feed:
        def __init__(self, broker):
            from btcquant.paper_runner import from_bar_dto

            self.ready = threading.Event()
            self.ready.set()
            self.events = queue.Queue()
            self.events.put(from_bar_dto(new))  # overlap startup and live delivery
            self.error = None

        def close(self):
            pass

    class RecoveringBroker(FakeBroker):
        def snapshots(self, **kwargs):
            for offset, ready in [(100, False), (300, False), (resume_ms, True), (resume_ms + 1, True)]:
                self._snapshot = {**self._snapshot, "now_ms": end_ms + offset, "tradable": ready}
                yield deepcopy(self._snapshot)

    class Observer(Strategy):
        def __init__(self):
            self.live = []

        def on_bar(self, ctx, b):
            if b.ts == end - timedelta(minutes=1):
                self.live.append((ctx.now, b.ts, broker._snapshot["now_ms"]))
                ctx.submit("BTC-USDT", "buy", D(1))

    monkeypatch.setattr("btcquant.paper_runner.ApiClient", Api)
    monkeypatch.setattr("btcquant.paper_runner.ClosedBars", Feed)
    monkeypatch.setattr("btcquant.paper_runner.current_time_ms", lambda b: b._snapshot["now_ms"])
    broker = RecoveringBroker(now_ms=end_ms + 100)
    observer = Observer()
    result = run_strategy(
        tmp_path / "entry.py", tmp_path / "run", broker=broker,
        options={"event_mode": "bar", "timeframe": "1m", "warmup": 1},
        strategy_override=(observer, {}),
    )
    assert observer.live == [(end - timedelta(minutes=1), end - timedelta(minutes=1), end_ms + resume_ms)]
    assert len(broker.requests) == expected_orders
    assert result["summary"]["callbacks"] == 1
    if expected_orders:
        assert broker.requests[0][2]["signal_ms"] == end_ms


@pytest.mark.parametrize("permanent", [False, True])
def test_windows_state_reader_lock_cannot_terminate_strategy(tmp_path, monkeypatch, permanent):
    original = Path.replace
    attempts = []

    def locked(source, target):
        if Path(target).name == "strategy-state.json":
            attempts.append(1)
            if permanent or len(attempts) < 3:
                raise PermissionError("simulated Windows reader without delete sharing")
        return original(source, target)

    monkeypatch.setattr(Path, "replace", locked)

    class Observer(Strategy):
        def on_quote(self, ctx, quote):
            pass

    broker = FakeBroker()
    outcome = run_strategy(
        tmp_path / "entry.py",
        tmp_path / "run",
        broker=broker,
        options={"event_mode": "quote"},
        strategy_override=(Observer(), {}),
    )
    assert outcome["summary"]["phase"] == "stopped"
    assert outcome["summary"]["callbacks"] == 5
    assert outcome["summary"]["state_write_retries"] >= 2
    if permanent:
        assert outcome["summary"]["state_write_skips"] >= 2


def test_client_freshness_clock_ignores_host_wall_clock_changes(monkeypatch):
    from btcquant.paper import PaperBroker

    broker = object.__new__(PaperBroker)
    broker._snapshot = {"now_ms": 10000}
    broker._snapshot_received_ns = 1_000_000_000
    monkeypatch.setattr("btcquant.paper.time.monotonic_ns", lambda: 1_025_000_000)
    monkeypatch.setattr("btcquant.paper.time.time_ns", lambda: 9_999_999_999_000_000_000)
    assert broker.current_time_ms() == 10025


def test_real_full_close_decimal_dust_does_not_become_a_ghost_position():
    start = initial()
    start["cash"] = "10000000"
    ledger = PaperEventLedger(start)
    a = fill(
        1,
        1000,
        "buy",
        "100",
        "60413.7",
        ".05",
        {
            "cash": "9999999.9500",
            "position_cost_usdt": "100",
            "position": "99.99917237315377141277558182",
            "average_entry": "60413.699999999999999999998324",
            "equity": "9999999.949172373153771412776",
            "mark_price": "60413.2",
        },
    )
    b = fill(
        2,
        1001,
        "sell",
        "99.98973742710676551841718298",
        "60407.5",
        "0.0499948687135533827592085915",
        {
            "cash": "9999999.889742558393212135658",
            "position_cost_usdt": "0",
            "position": "0",
            "average_entry": "0",
            "equity": "9999999.889742558393212135658",
            "mark_price": "60412.8",
        },
    )
    ledger.apply("fill", a)
    ledger.apply("fill", b)
    assert ledger.cost == ledger.average == 0


def test_a_real_tiny_server_position_is_not_rounded_to_zero():
    ledger = PaperEventLedger(initial())
    view, _ = ledger.apply(
        "fill", fill(1, 1000, "buy", "1e-17", 100, 0, account("10000", "1e-17", 100, 100))
    )
    assert ledger.cost == view["position_cost_usdt"] == D("1e-17")
