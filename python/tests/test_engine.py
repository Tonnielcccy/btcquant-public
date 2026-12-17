"""引擎级测试：确定性、截断、无未来函数、策略约束。

其中 `test_truncation_*` 是文档 §8 说的"性价比最高的一个测试"：
把数据截断到任意时刻，该时刻之前的成交必须完全一致。
实现只要几行，却能抓出 90% 的未来函数。
"""

from datetime import datetime, timedelta, timezone
from decimal import Decimal

import pytest
from conftest import D, FakeData, swap_instrument, synthetic_bars

from btcquant.broker import Side
from btcquant.engine import BacktestConfig, BacktestEngine
from btcquant.strategy import Strategy, StrategyViolation, validate_strategy_source

UTC = timezone.utc
START = datetime(2026, 1, 1, 0, 0, tzinfo=UTC)


class MaCross(Strategy):
    """最朴素的双均线：快线上穿慢线做多，下穿则平。只做多、固定 1 张。"""

    inst = "BTC-USDT-SWAP"

    def __init__(self, fast: int = 5, slow: int = 20):
        self.fast = fast
        self.slow = slow
        self.closes: list[Decimal] = []
        self.long = False

    def on_start(self, ctx):
        self.closes = []
        self.long = False

    def on_bar(self, ctx, bar):
        self.closes.append(bar.close)
        if len(self.closes) < self.slow + 1:
            return

        fast_ma = sum(self.closes[-self.fast:]) / D(self.fast)
        slow_ma = sum(self.closes[-self.slow:]) / D(self.slow)

        if fast_ma > slow_ma and not self.long:
            ctx.submit(self.inst, Side.BUY, D("1"))
            self.long = True
        elif fast_ma < slow_ma and self.long:
            ctx.close_position(self.inst)
            self.long = False


class UsesClock(Strategy):
    """故意违规：用真实时钟。必须被拒绝启动。"""

    inst = "BTC-USDT-SWAP"

    def on_bar(self, ctx, bar):
        from datetime import datetime as _dt

        if _dt.now().minute == 0:  # noqa: DTZ005
            ctx.submit(self.inst, Side.BUY, D("1"))


class BuyThenSell(Strategy):
    inst = "BTC-USDT-SWAP"

    def __init__(self):
        self.step = 0

    def on_start(self, ctx):
        self.step = 0

    def on_bar(self, ctx, bar):
        self.step += 1
        if self.step == 3:
            ctx.submit(self.inst, Side.BUY, D("1"))
        if self.step == 10:
            ctx.close_position(self.inst)


def run(strategy, bars, initial="10000", timeframe="1m", **kw):
    data = FakeData(bars, swap_instrument(bars.inst))
    cfg = BacktestConfig(
        inst=bars.inst,
        start=bars[0].ts,
        end=bars[-1].ts + timedelta(minutes=1),
        initial_cash=D(initial),
        timeframe=timeframe,
        **kw,
    )
    return BacktestEngine(data, strategy, cfg).run()


# ------------------------------------------------------------------ 确定性


def test_same_inputs_same_fills():
    bars = synthetic_bars(300)
    r1 = run(MaCross(), bars)
    r2 = run(MaCross(), bars)

    def key(f):
        return (f.ts, f.px, f.sz, f.fee, f.realized_pnl)

    assert [key(f) for f in r1.fills] == [key(f) for f in r2.fills]
    assert [p.equity for p in r1.equity] == [p.equity for p in r2.equity]
    assert r1.final_equity == r2.final_equity


# ------------------------------------------------------------------ 截断测试


@pytest.mark.parametrize("cut", [80, 150, 220])
def test_truncation_keeps_earlier_fills_identical(cut):
    """把 end 截断到 cut 根处，cut 之前的成交必须与全长回测完全一致。"""
    bars = synthetic_bars(300)
    cut_ts = bars[cut].ts

    full = run(MaCross(), bars)

    data = FakeData(bars, swap_instrument(bars.inst))
    cfg = BacktestConfig(
        inst=bars.inst,
        start=bars[0].ts,
        end=cut_ts,
        initial_cash=D("10000"),
        timeframe="1m",
    )
    truncated = BacktestEngine(data, MaCross(), cfg).run()

    def before(fills):
        return [(f.ts, f.px, f.sz) for f in fills if f.ts < cut_ts]

    assert before(full.fills) == before(truncated.fills), (
        "截断前后 cut 之前的成交不一致 → 存在未来函数"
    )


# --------------------------------------------------------------- 无未来函数


def test_all_fills_within_bar_range():
    bars = synthetic_bars(200)
    r = run(MaCross(), bars)
    by_ts = {b.ts: b for b in bars}
    for f in r.fills:
        b = by_ts[f.ts]
        assert b.low - D("1") <= f.px <= b.high + D("1"), (
            f"成交价 {f.px} 不在 {f.ts} 的 [{b.low}, {b.high}] 内"
        )


def test_first_fill_is_at_least_second_bar():
    """第一笔成交不可能发生在第一根 K 线（否则就是用当根收盘价成交）。"""
    bars = synthetic_bars(50)
    r = run(BuyThenSell(), bars)
    assert r.fills
    assert r.fills[0].ts > bars[0].ts


# --------------------------------------------------------------- 策略约束


def test_strategy_reading_wall_clock_is_rejected():
    with pytest.raises(StrategyViolation) as ei:
        validate_strategy_source(UsesClock)
    # 故意用别名 `_dt.now()` 绕过，仍然必须被抓住
    assert ".now()" in str(ei.value)
    assert "读真实时间" in str(ei.value)


def test_clean_strategy_passes():
    validate_strategy_source(MaCross)  # 不抛异常即通过


def test_ctx_now_equals_bar_ts():
    seen = []
    bars = synthetic_bars(10)

    class Recorder(Strategy):
        inst = "BTC-USDT-SWAP"

        def on_bar(self, ctx, bar):
            seen.append(ctx.now == bar.ts)

    run(Recorder(), bars)
    assert all(seen) and len(seen) == 10


# ------------------------------------------------------------------ 其他


def test_equity_curve_length_matches_bars():
    bars = synthetic_bars(64)
    r = run(MaCross(), bars)
    assert len(r.equity) == len(bars)


def test_initial_equity_equals_cash():
    bars = synthetic_bars(5)
    r = run(MaCross(), bars, initial="5000")
    assert r.equity[0].equity == D("5000")


def test_empty_range_raises():
    bars = synthetic_bars(10)
    data = FakeData(bars, swap_instrument(bars.inst))
    cfg = BacktestConfig(
        inst=bars.inst,
        start=bars[-1].ts + timedelta(days=1),
        end=bars[-1].ts + timedelta(days=2),
    )
    with pytest.raises(ValueError):
        BacktestEngine(data, MaCross(), cfg).run()


# ------------------------------------------------------------------ 资金费率


def test_funding_charged_to_long_position():
    from btcquant.data import FundingRate

    bars = synthetic_bars(120)
    funding = FundingRate(ts=bars[60].ts, rate=D("0.001"))

    class AlwaysLong(Strategy):
        inst = "BTC-USDT-SWAP"

        def on_start(self, ctx):
            self.bought = False

        def on_bar(self, ctx, bar):
            if not self.bought:
                ctx.submit(self.inst, Side.BUY, D("10"))
                self.bought = True

    data = FakeData(bars, swap_instrument(bars.inst), fundings=[funding])
    cfg = BacktestConfig(
        inst=bars.inst, start=bars[0].ts, end=bars[-1].ts + timedelta(minutes=1), initial_cash=D("10000")
    )
    result = BacktestEngine(data, AlwaysLong(), cfg).run()

    # 多头在正费率下付钱，且金额 = 张数 * ct_val * 价格 * 费率
    assert result.metrics["funding"] > 0
    pos_sz = D("10")
    ct_val = D("0.01")
    expected = pos_sz * ct_val * bars[60].open * D("0.001")
    assert abs(result.metrics["funding"] - float(expected)) < float(expected) * 0.02


def test_funding_disabled_gives_zero():
    from btcquant.data import FundingRate

    bars = synthetic_bars(60)
    data = FakeData(bars, swap_instrument(bars.inst), fundings=[FundingRate(bars[30].ts, D("0.001"))])
    cfg = BacktestConfig(
        inst=bars.inst,
        start=bars[0].ts,
        end=bars[-1].ts + timedelta(minutes=1),
        include_funding=False,
    )
    result = BacktestEngine(data, MaCross(), cfg).run()
    assert result.metrics["funding"] == 0.0
