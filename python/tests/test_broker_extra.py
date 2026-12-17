"""撮合边界：reduce_only 不反手、coid 不覆盖。"""

from datetime import datetime, timedelta, timezone

from conftest import D, swap_instrument

from btcquant.broker import BacktestBroker, OrderStatus, Request, Side
from btcquant.data import Bar

UTC = timezone.utc
T = datetime(2026, 1, 1, 0, 0, tzinfo=UTC)


def bar(offset=0, o="100", h="101", l="99", c="100", vol="100000"):
    return Bar(
        ts=T + timedelta(minutes=offset),
        open=D(o),
        high=D(h),
        low=D(l),
        close=D(c),
        vol=D(vol),
        is_closed=True,
    )


def make(cash="10000", **kw):
    inst = swap_instrument()
    return BacktestBroker({inst.inst_id: inst}, D(cash), **kw), inst


def test_reduce_only_never_flips_position():
    broker, inst = make()
    broker.submit(Request(inst.inst_id, Side.BUY, D("1")), T)
    broker.process_bar(inst.inst_id, bar(1))
    assert broker.position(inst.inst_id).sz == D("1")

    order = broker.submit(
        Request(inst.inst_id, Side.SELL, D("10"), reduce_only=True), T + timedelta(minutes=1)
    )
    fills = broker.process_bar(inst.inst_id, bar(2))

    assert len(fills) == 1
    assert fills[0].sz == D("1"), "reduce_only 只能平掉 1 张，不能反手 9 张空单"
    assert order.status is OrderStatus.CANCELED, "剩余 9 张没有对应持仓，应撤销"
    assert broker.position(inst.inst_id).sz == D("0")
    assert order.coid not in broker.pending


def test_reduce_only_closing_short_side_works():
    broker, inst = make()
    broker.submit(Request(inst.inst_id, Side.SELL, D("2")), T)
    broker.process_bar(inst.inst_id, bar(1))
    assert broker.position(inst.inst_id).sz == D("-2")

    order = broker.submit(
        Request(inst.inst_id, Side.BUY, D("5"), reduce_only=True), T + timedelta(minutes=1)
    )
    fills = broker.process_bar(inst.inst_id, bar(2))
    assert fills[0].sz == D("2")
    assert order.status is OrderStatus.CANCELED
    assert broker.position(inst.inst_id).sz == D("0")


def test_duplicate_coid_is_rejected_instead_of_overwritten():
    broker, inst = make()
    first = broker.submit(Request(inst.inst_id, Side.BUY, D("1"), coid="abc"), T)
    second = broker.submit(Request(inst.inst_id, Side.BUY, D("1"), coid="abc"), T)

    assert first.status is OrderStatus.PENDING
    assert second.status is OrderStatus.REJECTED
    assert "重复的 coid" in second.reject_reason
    assert broker.orders["abc"] is first
    assert len(broker.pending) == 1


def test_reduce_only_is_allowed_even_when_equity_is_negative():
    broker, inst = make()
    broker.submit(Request(inst.inst_id, Side.BUY, D("1")), T)
    broker.process_bar(inst.inst_id, bar(1))
    broker.cash = D("-1000")  # 模拟已经穿仓：平仓单不能被保证金检查挡住

    order = broker.submit(
        Request(inst.inst_id, Side.SELL, D("1"), reduce_only=True), T + timedelta(minutes=1)
    )
    fills = broker.process_bar(inst.inst_id, bar(2))
    assert len(fills) == 1
    assert order.status is OrderStatus.FILLED
    assert broker.position(inst.inst_id).sz == D("0")
