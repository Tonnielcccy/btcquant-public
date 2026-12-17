import json
import time
from copy import deepcopy
from datetime import datetime, timedelta, timezone
from decimal import Decimal

import pytest

from btcquant import OrderStatus, Side, Strategy
from btcquant.data import Bar
from btcquant.paper_runner import BarClock, StrategyBroker, load_strategy, run_strategy
from btcquant.strategy import Context

UTC = timezone.utc


class FakeBroker:
    def __init__(self, now_ms=None):
        self.session_id = "test-strategy"
        self.base = "http://127.0.0.1:1"
        self.now_ms = now_ms or time.time_ns() // 1000000
        self._snapshot = {
            "config": {"inst": "BTC-USDT", "capital": "10000", "max_age_ms": 1000},
            "product": {"multiplier": "1"},
            "now_ms": self.now_ms,
            "position": "0",
            "average_entry": "0",
            "cash": "10000",
            "equity": "10000",
            "orders": [],
            "fills": [],
            "running": True,
            "tradable": True,
            "mark_price": None,
            "settled_funding": "0",
        }
        self.pending = []
        self.requests = []
        self.stopped = False

    @property
    def cash(self):
        return Decimal(self._snapshot["cash"])

    @property
    def equity(self):
        return Decimal(self._snapshot["equity"])

    @property
    def position(self):
        return Decimal(self._snapshot["position"])

    @property
    def avg_price(self):
        return Decimal(self._snapshot["average_entry"])

    def place(self, side, size, **kwargs):
        raw = {
            "request": {
                "client_order_id": kwargs["client_order_id"],
                "side": side,
                "size": str(size),
            },
            "status": "pending",
            "filled": "0",
            "average": "0",
            "reason": "",
        }
        self.requests.append((side, size, kwargs))
        self.pending.append(raw)
        return raw

    def snapshots(self, **kwargs):
        for i in range(5):
            s = deepcopy(self._snapshot)
            s["now_ms"] = self.now_ms + i
            for raw in self.pending:
                raw = deepcopy(raw)
                raw.update(status="filled", filled=raw["request"]["size"], average="100")
                s["orders"].insert(0, raw)
                sign = 1 if raw["request"]["side"] == "buy" else -1
                s["position"] = str(Decimal(s["position"]) + sign * Decimal(raw["filled"]))
                s["average_entry"] = "100" if Decimal(s["position"]) else "0"
                s["fills"].insert(
                    0,
                    {
                        "order_id": raw["request"]["client_order_id"],
                        "timestamp_ms": self.now_ms + i,
                        "side": raw["request"]["side"],
                        "size": raw["filled"],
                        "price": "100",
                        "fee": "0",
                    },
                )
            self.pending.clear()
            s["book"] = {
                "sequence": i,
                "exchange_ms": self.now_ms,
                "bids": [{"price": "99"}],
                "asks": [{"price": "101"}],
            }
            self._snapshot = s
            yield s

    def stop(self):
        self.stopped = True
        self.pending.clear()

    def cancel_order(self, coid):
        self.pending = [o for o in self.pending if o["request"]["client_order_id"] != coid]


def bar(at, value="100"):
    return Bar(at, *(Decimal(value) for _ in range(4)), Decimal("1"), True)


def test_declarative_quote_strategy_automatically_opens_closes_and_gets_fill_callbacks(tmp_path):
    path = tmp_path / "strategy.py"
    path.write_text(
        """
def on_quote(ctx, quote):
    if not ctx.state.get("entered"):
        ctx.buy("1")
        ctx.state["entered"] = True
    elif ctx.position > 0 and not ctx.state.get("exited"):
        ctx.sell(ctx.position, reduce_only=True)
        ctx.state["exited"] = True
def on_fill(ctx, fill):
    ctx.state["fill_count"] = ctx.state.get("fill_count", 0) + 1
if __name__ == "__main__":
    raise RuntimeError("历史回测入口不应被执行")
""",
        encoding="utf-8",
    )
    broker = FakeBroker()
    run_strategy(
        path, tmp_path / "run", broker=broker, options={"event_mode": "quote", "warmup": 0}
    )
    assert [r[0] for r in broker.requests] == ["buy", "sell"]
    assert all(r[2]["client_order_id"].startswith("strategy-") for r in broker.requests)
    assert broker.position == 0 and broker.stopped
    report = json.loads((tmp_path / "run/strategy-state.json").read_text())
    assert report["callbacks"] == 5 and report["fills"] == 2 and report["signals"] == 2
    assert Decimal(report["net_value"]) == 1 and Decimal(report["return_pct"]) == 0


def test_warmup_reuses_context_but_never_posts_orders():
    broker = FakeBroker()
    adapter = StrategyBroker(broker)
    ctx = Context(adapter)
    ctx._set_now(datetime.now(UTC), broker.equity)
    order = ctx.submit("BTC-USDT", Side.BUY, "1")
    assert order.status == OrderStatus.REJECTED and not broker.requests
    adapter.enabled = True
    adapter.signal_ms = broker.now_ms
    assert ctx.submit("BTC-USDT", Side.BUY, "1").status == OrderStatus.PENDING
    assert len(broker.requests) == 1


def test_factory_parameters_and_strategy_class_reuse(tmp_path):
    path = tmp_path / "factor.py"
    path.write_text("""
def build_strategy(size="1"):
    def strategy(ctx, bar):
        ctx.state["configured_size"] = size
    return strategy
""")
    strategy, _ = load_strategy(path, "BTC-USDT", {"size": "2"}, "bar")
    broker = FakeBroker()
    ctx = Context(StrategyBroker(broker))
    ctx._set_now(datetime.now(UTC), broker.equity)
    strategy.on_bar(ctx, bar(datetime.now(UTC)))
    assert ctx.state["configured_size"] == "2"
    path.write_text("""
from btcquant import Strategy
class MyStrategy(Strategy):
    def on_bar(self, ctx, bar):
        ctx.state["class_called"] = True
""")
    strategy, _ = load_strategy(path, "BTC-USDT", {}, "bar")
    assert isinstance(strategy, Strategy)
    strategy.on_bar(ctx, bar(datetime.now(UTC)))
    assert ctx.state["class_called"]


def test_bar_clock_only_dispatches_complete_contiguous_periods_once():
    start = datetime(2026, 11, 28, 0, 0, tzinfo=UTC)
    clock = BarClock("BTC-USDT", "5m")
    for i in range(4):
        assert clock.push(bar(start + timedelta(minutes=i)))[0] is None
    closed, gap = clock.push(bar(start + timedelta(minutes=4)))
    assert closed.is_closed and closed.vol == 5 and gap is None
    assert clock.push(bar(start + timedelta(minutes=4)))[0] is None
    _, gap = clock.push(bar(start + timedelta(minutes=6)))
    assert gap[2] == 1
    for i in range(7, 10):
        assert clock.push(bar(start + timedelta(minutes=i)))[0] is None


def test_loader_failure_and_strategy_error_stop_account(tmp_path):
    path = tmp_path / "invalid.py"
    path.write_text("x = 1")
    broker = FakeBroker()
    with pytest.raises(ValueError, match="需要"):
        run_strategy(path, tmp_path / "bad", broker=broker, options={"event_mode": "quote"})
    assert broker.stopped
    path.write_text('def on_quote(ctx, quote):\n    raise ValueError("strategy failed")\n')
    broker = FakeBroker()
    with pytest.raises(ValueError, match="strategy failed"):
        run_strategy(path, tmp_path / "failed", broker=broker, options={"event_mode": "quote"})
    assert (
        broker.stopped
        and json.loads((tmp_path / "failed/strategy-state.json").read_text())["phase"] == "failed"
    )


def test_old_module_level_loops_are_rejected_and_sdk_bindings_are_restored(tmp_path):
    import btcquant

    original = btcquant.run_paper
    path = tmp_path / "old.py"
    path.write_text("from btcquant import run_paper\nrun_paper(lambda ctx, quote: None)\n")
    with pytest.raises(ValueError, match="运行循环"):
        load_strategy(path, "BTC-USDT", {}, "quote")
    assert btcquant.run_paper is original
