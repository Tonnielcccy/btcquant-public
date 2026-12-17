"""OKX 产品级规则：现货现金约束、永续杠杆/保证金边界。"""

from datetime import datetime, timezone

import pytest
from conftest import D, spot_instrument, swap_instrument

from btcquant.broker import BacktestBroker, OrderStatus, OrderType, Request, Side
from btcquant.data import Bar

UTC = timezone.utc
T = datetime(2026, 1, 1, 0, 0, tzinfo=UTC)


def test_spot_rejects_leverage():
    with pytest.raises(ValueError, match="现货.*杠杆"):
        BacktestBroker(
            {"BTC-USDT": spot_instrument()},
            D("10000"),
            leverage=D("2"),
        )


def test_swap_rejects_leverage_above_okx_max():
    with pytest.raises(ValueError, match="最大杠杆"):
        BacktestBroker(
            {"BTC-USDT-SWAP": swap_instrument()},
            D("10000"),
            leverage=D("101"),
        )


def test_limit_price_must_follow_tick_size():
    inst = spot_instrument()  # tick_sz = 0.1
    broker = BacktestBroker({inst.inst_id: inst}, D("10000"))
    order = broker.submit(
        Request(inst.inst_id, Side.BUY, D("0.01"), OrderType.LIMIT, D("100.05")),
        T,
    )
    assert order.status is OrderStatus.REJECTED
    assert "tick_sz" in order.reject_reason


def test_spot_sell_rejected_at_submit_when_no_holding():
    inst = spot_instrument()
    broker = BacktestBroker({inst.inst_id: inst}, D("10000"))
    order = broker.submit(Request(inst.inst_id, Side.SELL, D("0.01")), T)
    assert order.status is OrderStatus.REJECTED
    assert "可卖数量不足" in order.reject_reason
    assert broker.pending == []


def test_spot_pending_sells_reserve_holding():
    inst = spot_instrument()
    broker = BacktestBroker({inst.inst_id: inst}, D("10000"))
    broker.submit(Request(inst.inst_id, Side.BUY, D("0.01")), T)
    broker.process_bar(
        inst.inst_id,
        Bar(
            ts=T.replace(minute=1),
            open=D("100"),
            high=D("100"),
            low=D("100"),
            close=D("100"),
            vol=D("10000"),
            is_closed=True,
        ),
    )
    first = broker.submit(
        Request(inst.inst_id, Side.SELL, D("0.006"), OrderType.LIMIT, D("100")),
        T.replace(minute=2),
    )
    second = broker.submit(
        Request(inst.inst_id, Side.SELL, D("0.006"), OrderType.LIMIT, D("100")),
        T.replace(minute=2),
    )
    assert first.status is OrderStatus.PENDING
    assert second.status is OrderStatus.REJECTED
    assert "可卖数量不足" in second.reject_reason


def test_spot_has_no_funding():
    inst = spot_instrument()
    broker = BacktestBroker({inst.inst_id: inst}, D("10000"))
    with pytest.raises(ValueError, match="现货.*资金费率"):
        broker.apply_funding(inst.inst_id, D("0.0001"), D("100"))
