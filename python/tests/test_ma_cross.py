"""单文件测试策略在本地模拟中只能提交市价意图。"""

from datetime import datetime, timedelta, timezone
from decimal import Decimal
from types import SimpleNamespace

import pytest
from test_paper_runner import FakeBroker

from btcquant import OrderStatus
from btcquant.paper_runner import StrategyBroker
from btcquant.strategy import Context
from strategies.ma_cross import MaCrossStrategy


def setup_strategy():
    broker = FakeBroker()
    adapter = StrategyBroker(broker)
    adapter.signal_ms = broker.now_ms
    ctx = Context(adapter)
    ctx._set_now(datetime.fromtimestamp(broker.now_ms / 1000, timezone.utc), broker.equity)
    strategy = MaCrossStrategy(inst="BTC-USDT", fast=2, slow=3, size="100", close_only=True)
    strategy.on_start(ctx)

    def push(price):
        ctx._set_now(ctx.now + timedelta(minutes=1), broker.equity)
        strategy.on_bar(ctx, SimpleNamespace(close=Decimal(price)))

    return broker, adapter, ctx, strategy, push


def test_warmup_cannot_leave_pending_orders_or_send_duplicate_entries():
    broker, adapter, ctx, strategy, push = setup_strategy()
    adapter.enabled = False
    for price in range(96, 100):
        push(price)
    assert not broker.requests and not strategy.pending
    adapter.enabled = True
    push(100)
    assert len(broker.requests) == 1
    side, amount, options = broker.requests[0]
    assert side == "buy" and amount == Decimal(100) and not options["reduce_only"]
    assert options["limit"] is None
    # 未成交的 IOC 在服务端撤销，策略应能解除等待并重新评估。
    adapter.orders[strategy.pending].status = OrderStatus.CANCELED
    push(101)
    assert len(broker.requests) == 1 and not strategy.pending
    strategy.on_data_gap(ctx, ctx.now, ctx.now + timedelta(minutes=2), 1)
    push(102)
    assert len(broker.requests) == 1
    for price in (103, 104, 105):
        push(price)
    assert len(broker.requests) == 2


@pytest.mark.parametrize("price,reason", [("99.5", "sl"), ("101", "tp")])
def test_partial_close_keeps_exit_intent_after_gap_and_price_recovery(price, reason):
    broker, adapter, ctx, strategy, push = setup_strategy()
    adapter.enabled = True
    broker._snapshot.update(position="100", average_entry="100")
    strategy.on_data_gap(ctx, ctx.now, ctx.now + timedelta(minutes=2), 1)
    push(price)
    assert strategy.exit_reason == reason
    broker._snapshot["position"] = "40"
    strategy.on_fill(ctx, SimpleNamespace(coid=strategy.pending))
    push("100")
    assert [amount for _, amount, _ in broker.requests] == [100, 40]
    for side, _, options in broker.requests:
        assert side == "sell" and options["reduce_only"] and options["close_all"]
        assert options["limit"] is None
    broker._snapshot["position"] = "0"
    strategy.on_fill(ctx, SimpleNamespace(coid=strategy.pending))
    assert strategy.pending is None and strategy.exit_reason is None
