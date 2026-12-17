"""测试夹具：确定性合成数据 + 假数据源。

**不用 random。** 生成价格的公式是纯函数，任何机器上跑出来都一样——
否则"同参重跑结果一致"这条测试本身就没有意义。
"""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from decimal import Decimal
from typing import Iterable

from btcquant.data import Bar, BarSeries, FundingRate, Instrument, aggregate

UTC = timezone.utc
D = Decimal


def swap_instrument(inst_id: str = "BTC-USDT-SWAP") -> Instrument:
    return Instrument(
        inst_id=inst_id,
        inst_type="SWAP",
        ct_val=D("0.01"),
        lot_sz=D("0.01"),
        min_sz=D("0.01"),
        tick_sz=D("0.1"),
        max_lever=D("100"),
    )


def spot_instrument(inst_id: str = "BTC-USDT") -> Instrument:
    return Instrument(
        inst_id=inst_id,
        inst_type="SPOT",
        ct_val=None,
        lot_sz=D("0.00000001"),
        min_sz=D("0.00001"),
        tick_sz=D("0.1"),
        max_lever=None,
    )


def synthetic_bars(
    n: int,
    start: datetime | None = None,
    base: Decimal = D("68000"),
    inst: str = "BTC-USDT-SWAP",
    amplitude: Decimal = D("60"),
) -> BarSeries:
    """生成 n 根 1m K 线：正弦波 + 线性漂移，完全确定。"""
    start = start or datetime(2026, 1, 1, 0, 0, tzinfo=UTC)
    bars: list[Bar] = []
    prev_close = base
    for i in range(n):
        # 用整数运算的伪振荡，避免浮点
        wobble = (D(i % 97) - D(48)) * amplitude / D(48)
        close = base + wobble
        open_ = prev_close
        high = max(open_, close) + amplitude / D(4)
        low = min(open_, close) - amplitude / D(4)
        vol = D(1000) + D(i % 31) * D(10)
        bars.append(
            Bar(
                ts=start + timedelta(minutes=i),
                open=open_,
                high=high,
                low=low,
                close=close,
                vol=vol,
                is_closed=True,
            )
        )
        prev_close = close
    return BarSeries(inst, "1m", bars)


def jagged_bars(prices: Iterable[Decimal], start: datetime | None = None, inst: str = "BTC-USDT-SWAP") -> BarSeries:
    """按给定收盘价序列造 K 线，开盘价 = 上一根的收盘价。"""
    start = start or datetime(2026, 1, 1, 0, 0, tzinfo=UTC)
    prices = list(prices)
    bars: list[Bar] = []
    prev = prices[0]
    for i, px in enumerate(prices):
        bars.append(
            Bar(
                ts=start + timedelta(minutes=i),
                open=prev,
                high=max(prev, px),
                low=min(prev, px),
                close=px,
                vol=D(10000),
                is_closed=True,
            )
        )
        prev = px
    return BarSeries(inst, "1m", bars)


class FakeData:
    """最小 DataClient 替身：只实现引擎用到的三个方法。"""

    def __init__(
        self,
        bars: BarSeries,
        instrument: Instrument | None = None,
        fundings: list[FundingRate] | None = None,
    ):
        self._bars = bars
        self._inst = instrument or swap_instrument(bars.inst)
        self._fundings = fundings or []

    def bars(self, inst_id, start=None, end=None, timeframe="1m"):
        out = self._bars
        if start is not None:
            out = BarSeries(out.inst, out.timeframe, [b for b in out if b.ts >= start])
        if end is not None:
            out = BarSeries(out.inst, out.timeframe, [b for b in out if b.ts < end])
        if timeframe != out.timeframe:
            return aggregate(out, timeframe)
        return out

    def instrument(self, inst_id):
        return self._inst

    def funding(self, inst_id, start, end):
        return [f for f in self._fundings if start <= f.ts < end]
