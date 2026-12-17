"""SDK 审计回归：用可手算的账户验证成交容量、事件时序及资金守恒。"""

from dataclasses import replace
from datetime import datetime, timedelta, timezone
from decimal import Decimal

import pytest
from conftest import spot_instrument, swap_instrument

from btcquant import BacktestConfig, BacktestEngine, Fees, Strategy
from btcquant.broker import BacktestBroker, Liquidation, OrderStatus, OrderType, Request, Side
from btcquant.data import Bar, BarSeries, FundingRate, MemoryData
from btcquant.usdt import UsdtBacktestBroker

D = Decimal
T = datetime(2026, 1, 1, tzinfo=timezone.utc)
ZERO_FEES = Fees(spot_maker=0, spot_taker=0, swap_maker=0, swap_taker=0)


def bar(minute=0, price="100", volume="100000", *, low=None, high=None):
    p = D(price)
    return Bar(
        T + timedelta(minutes=minute),
        p,
        D(high) if high else p,
        D(low) if low else p,
        p,
        D(volume),
        True,
    )


def broker(*, usdt=False, spot=False, cash="10000", **options):
    inst = spot_instrument() if spot else swap_instrument()
    values = {"fees": ZERO_FEES, "slippage_bps": D(0), **options}
    cls = UsdtBacktestBroker if usdt else BacktestBroker
    return cls({inst.inst_id: inst}, D(cash), **values), inst


def test_partial_order_continues_and_reports_weighted_execution_price():
    b, i = broker(participation_cap=D("0.1"))
    o = b.submit(Request(i.inst_id, Side.BUY, D(10)), T)
    b.process_bar(i.inst_id, bar(1, "100", "50"))
    b.process_bar(i.inst_id, bar(2, "110", "50"))
    assert o.status is OrderStatus.FILLED
    assert o.filled_sz == D(10) and o.avg_px == D(105)
    assert b.position(i.inst_id).sz == D(10)


@pytest.mark.parametrize("usdt", [False, True])
def test_all_orders_share_one_bar_participation_budget(usdt):
    b, i = broker(usdt=usdt, participation_cap=D("0.1"))
    for _ in range(2):
        b.submit(Request(i.inst_id, Side.BUY, D(4)), T)
    fills = b.process_bar(i.inst_id, bar(1, volume="50"))
    assert sum(f.sz for f in fills) == D(5)
    assert sum(f.sz for f in b.process_bar(i.inst_id, bar(1, volume="50"))) == 0


@pytest.mark.parametrize(
    "side,trigger,opening,low,high,expected",
    [
        (Side.BUY, "110", "100", "95", "120", "110.11"),
        (Side.SELL, "90", "100", "80", "105", "89.91"),
        (Side.SELL, "90", "80", "75", "85", "79.92"),
    ],
)
def test_stop_market_fills_include_adverse_slippage(side, trigger, opening, low, high, expected):
    b, i = broker(slippage_bps=D(10))
    b.submit(Request(i.inst_id, side, D(1), OrderType.STOP, D(trigger)), T)
    f = b.process_bar(i.inst_id, bar(1, opening, low=low, high=high))[0]
    assert f.px == D(expected)


def test_triggered_stop_remainder_stays_market_after_price_recovers():
    b, i = broker(participation_cap=D("0.1"))
    o = b.submit(Request(i.inst_id, Side.SELL, D(2), OrderType.STOP, D(90)), T)
    b.process_bar(i.inst_id, bar(1, "100", "10", low="89"))
    b.process_bar(i.inst_id, bar(2, "100", "10"))
    assert o.status is OrderStatus.FILLED and o.filled_sz == D(2)


class FillObserver(Strategy):
    def __init__(self, cancel_second=False):
        self.cancel_second = cancel_second
        self.seen = []
        self.second = None

    def on_bar(self, ctx, bar):
        if bar.ts == T:
            ctx.submit("BTC-USDT-SWAP", Side.BUY, D(1))
            self.second = ctx.submit("BTC-USDT-SWAP", Side.BUY, D(1)).coid

    def on_fill(self, ctx, fill):
        self.seen.append((ctx.position(fill.inst).sz, ctx.equity, ctx.cash))
        if self.cancel_second:
            ctx.cancel(self.second)


def run(
    strategy,
    prices=("100", "100", "100"),
    *,
    funds=(),
    timeframe="1m",
    usdt=False,
    cash="10000",
    leverage=1,
    fees=ZERO_FEES,
    tiers=(),
):
    step = 1440 if timeframe == "1D" else 1
    inst = swap_instrument()
    bars = BarSeries(inst.inst_id, timeframe, (bar(n * step, p) for n, p in enumerate(prices)))
    data = MemoryData(bars, inst, funds, tiers)
    cfg = BacktestConfig(
        inst.inst_id,
        T,
        T + timedelta(minutes=step * len(prices)),
        timeframe=timeframe,
        initial_cash=D(cash),
        leverage=D(leverage),
        fees=fees,
        slippage_bps=0,
        order_unit="USDT" if usdt else "native",
    )
    return BacktestEngine(data, strategy, cfg).run()


def test_fill_callbacks_see_each_fill_account_and_can_cancel_next_order():
    observer = FillObserver(cancel_second=True)
    r = run(observer)
    assert len(r.fills) == 1
    assert observer.seen == [(D(1), D(10000), D(10000))]


def test_fill_callback_equity_includes_fee_and_incremental_position():
    observer = FillObserver()
    run(observer, fees=Fees(swap_taker=D("0.01")))
    assert observer.seen == [(D(1), D("9999.99"), D("9999.99")), (D(2), D("9999.98"), D("9999.98"))]


class EnterOnce(Strategy):
    def __init__(self, size="100"):
        self.size = D(size)
        self.funding_times = []

    def on_bar(self, ctx, bar):
        if bar.ts == T:
            ctx.submit("BTC-USDT-SWAP", Side.BUY, self.size)

    def on_funding(self, ctx, rate, payment):
        self.funding_times.append(ctx.now)


@pytest.mark.parametrize("usdt", [False, True])
def test_daily_funding_is_settled_inside_final_bar_at_its_actual_time(usdt):
    funds = [FundingRate(T + timedelta(hours=h), D("0.01")) for h in (8, 16, 24, 32, 40)]
    s = EnterOnce()
    r = run(s, prices=("100", "100"), funds=funds, timeframe="1D", usdt=usdt)
    assert r.metrics["funding"] == 2.0
    assert r.final_equity == D(9998)
    assert s.funding_times == [f.ts for f in funds]


def test_duplicate_funding_is_not_double_charged_and_conflicts_are_rejected():
    f = FundingRate(T + timedelta(minutes=2), D("0.01"))
    r = run(EnterOnce(), funds=(f, f))
    assert r.metrics["funding"] == 1.0
    conflict = FundingRate(f.ts, D("0.02"))
    with pytest.raises(ValueError, match="资金费"):
        run(EnterOnce(), funds=(f, conflict))


def test_native_liquidation_is_a_recorded_fill_and_counts_turnover():
    b, i = broker(cash="100", leverage=D(100))
    b.submit(Request(i.inst_id, Side.BUY, D(1000)), T)
    b.process_bar(i.inst_id, bar(1))
    with pytest.raises(Liquidation):
        b.check_liquidation({i.inst_id: D(90)}, T + timedelta(minutes=2))
    assert len(b.fills) == 2 and b.fills[-1].tag == "liquidation"
    assert b.turnover == D(1900)
    assert b.fills[-1].realized_pnl == D(-100)
    assert b.position(i.inst_id).sz == 0
    assert (
        b.submit(Request(i.inst_id, Side.BUY, D(1)), T + timedelta(minutes=3)).status
        is OrderStatus.REJECTED
    )


def test_engine_liquidation_has_unique_terminal_point_and_executed_coverage():
    r = run(EnterOnce("1000"), prices=("100", "100", "90", "100"), cash="100", leverage=100)
    assert r.liquidated
    assert len({p.ts for p in r.equity}) == len(r.equity)
    assert r.equity[-1].position == 0
    assert r.data_summary["last_ts"] == int(r.equity[-1].ts.timestamp())
    assert r.data_summary["bars"] == len(r.equity)


def test_account_margin_and_liquidation_are_aggregated_across_instruments():
    one = replace(swap_instrument("A-USDT-SWAP"), ct_val=D(1))
    two = replace(one, inst_id="B-USDT-SWAP")
    b = BacktestBroker({one.inst_id: one, two.inst_id: two}, D(100), fees=ZERO_FEES, slippage_bps=0)
    for i in (one, two):
        b.submit(Request(i.inst_id, Side.BUY, D("0.6")), T)
        b.process_bar(i.inst_id, bar(1))
    assert len(b.fills) == 1 and len(b.rejected) == 1

    b = BacktestBroker(
        {one.inst_id: one, two.inst_id: two},
        D(100),
        fees=ZERO_FEES,
        slippage_bps=0,
        leverage=100,
        maintenance_margin_ratio=D("0.04"),
    )
    for i in (one, two):
        b.submit(Request(i.inst_id, Side.BUY, D(10)), T)
        b.process_bar(i.inst_id, bar(1))
    with pytest.raises(Liquidation):
        b.check_liquidation({one.inst_id: D(98), two.inst_id: D(98)}, T + timedelta(minutes=2))
    assert all(b.position(i.inst_id).is_flat for i in (one, two))


def test_usdt_spot_minimum_fee_cannot_overdraw_cash():
    b, i = broker(usdt=True, spot=True, cash="100", fees=Fees(spot_taker=0, min_fee=2))
    b.submit(Request(i.inst_id, Side.BUY, D(100)), T)
    b.process_bar(i.inst_id, bar(1))
    assert b.cash >= 0
    assert b.fills[0].sz == 98 and b.fills[0].fee == 2


def test_usdt_partial_close_all_does_not_claim_position_was_fully_closed():
    b, i = broker(usdt=True, participation_cap=D("0.1"))
    b.submit(Request(i.inst_id, Side.BUY, D(100)), T)
    b.process_bar(i.inst_id, bar(1))
    o = b.submit(
        Request(i.inst_id, Side.SELL, D(100), reduce_only=True, close_all=True),
        T + timedelta(minutes=1),
    )
    b.process_bar(i.inst_id, bar(2, volume="50"))
    assert b.position(i.inst_id).sz == 95
    assert o.status is OrderStatus.CANCELED and o.filled_sz == 5


def test_usdt_honors_position_tiers_in_liquidation():
    b, i = broker(
        usdt=True, cash="100", leverage=10, tiers={"BTC-USDT-SWAP": [(D(0), None, D("0.2"))]}
    )
    b.submit(Request(i.inst_id, Side.BUY, D(400)), T)
    b.process_bar(i.inst_id, bar(1))
    with pytest.raises(Liquidation):
        b.check_liquidation({i.inst_id: D(90)}, T + timedelta(minutes=2))
    assert b.position(i.inst_id).is_flat


@pytest.mark.parametrize("rate,price", [("NaN", "100"), ("0.01", "NaN"), ("0.01", "-1")])
def test_usdt_funding_validates_before_mutating_account(rate, price):
    b, i = broker(usdt=True)
    with pytest.raises(ValueError):
        b.apply_funding(i.inst_id, D(rate), D(price))
    assert b.cash == 10000 and b.funding_paid == 0


def test_closed_bar_cannot_be_replaced_by_older_unclosed_update():
    closed = bar()
    stale = replace(closed, close=D(101), high=D(101), is_closed=False)
    series = BarSeries("BTC-USDT", "1m", [closed, stale])
    assert series[0] == closed


def test_memory_snapshot_cannot_mislabel_another_instruments_prices():
    bars = BarSeries("OTHER-USDT", "1m", [bar()])
    with pytest.raises(ValueError, match="品种"):
        MemoryData(bars, swap_instrument())


def test_engine_rejects_data_source_that_ignores_requested_timeframe():
    inst = swap_instrument()

    class WrongPeriod(MemoryData):
        def bars(self, *args):
            return self.series

    data = WrongPeriod(BarSeries(inst.inst_id, "1m", [bar(0), bar(1)]), inst)
    cfg = BacktestConfig(inst.inst_id, T, T + timedelta(hours=1), timeframe="5m", execution_mode="bar")
    with pytest.raises(ValueError, match="周期"):
        BacktestEngine(data, EnterOnce(), cfg).run()


def test_contract_fill_notional_includes_contract_face_value():
    b, i = broker()
    b.submit(Request(i.inst_id, Side.BUY, D(1)), T)
    f = b.process_bar(i.inst_id, bar(1))[0]
    assert f.notional == D(1)


def test_fractional_usdt_contract_size_between_lot_tiers_does_not_jump_to_last_tier():
    tiers = [(D(0), D(1000), D("0.004")),
             (D("1000.01"), D(5000), D("0.005")),
             (D("5000.01"), None, D("0.02"))]
    b, i = broker(usdt=True, tiers={"BTC-USDT-SWAP": tiers})
    # 1000.005 USDT @ 100 / ctVal 0.01 = 1000.005 张，位于原生 lot 边界之间。
    assert b.maintenance_for(i.inst_id, D("1000.005"), D(100)) == D("4.00002000")


def test_opening_gap_liquidates_before_a_later_price_recovery():
    inst = swap_instrument()
    bars = BarSeries(
        inst.inst_id,
        "1m",
        [
            bar(0),
            bar(1),
            Bar(T + timedelta(minutes=2), D(80), D(100), D(80), D(100), D(10000), True),
        ],
    )
    cfg = BacktestConfig(
        inst.inst_id,
        T,
        T + timedelta(minutes=3),
        initial_cash=D(100),
        leverage=D(100),
        slippage_bps=0,
        fees=ZERO_FEES,
    )
    r = BacktestEngine(MemoryData(bars, inst), EnterOnce("1000"), cfg).run()
    assert r.liquidated and r.fills[-1].tag == "liquidation"
    assert r.fills[-1].px == 80 and r.equity[-1].position == 0


def test_daily_funding_uses_available_minute_open_at_settlement():
    inst = swap_instrument()
    points = [bar(n) for n in range(2880)]
    points[32 * 60] = bar(32 * 60, "200")
    points[40 * 60] = bar(40 * 60, "300")
    funds = [FundingRate(T + timedelta(hours=h), D("0.01")) for h in (32, 40)]
    data = MemoryData(BarSeries(inst.inst_id, "1m", points), inst, funds)
    cfg = BacktestConfig(
        inst.inst_id, T, T + timedelta(days=2), timeframe="1D", slippage_bps=0, fees=ZERO_FEES
    )
    r = BacktestEngine(data, EnterOnce(), cfg).run()
    assert r.metrics["funding"] == 5.0 and r.final_equity == 9995
    assert r.data_summary["funding_price_approximations"] == 0


@pytest.mark.parametrize("bad", ["NaN", "Infinity", "-0.01", "1.01"])
def test_participation_rejects_nonfinite_or_out_of_range_values(bad):
    with pytest.raises(ValueError):
        broker(participation_cap=D(bad))


def test_usdt_capacity_is_converted_at_execution_price_not_future_close():
    inst = swap_instrument()
    points = BarSeries(
        inst.inst_id,
        "1m",
        [bar(0), Bar(T + timedelta(minutes=1), D(100), D(200), D(100), D(200), D(50), True)],
    )
    cfg = BacktestConfig(
        inst.inst_id,
        T,
        T + timedelta(minutes=2),
        order_unit="USDT",
        participation_cap=D("0.1"),
        fees=ZERO_FEES,
        slippage_bps=0,
    )
    r = BacktestEngine(MemoryData(points, inst), EnterOnce("100"), cfg).run()
    assert r.fills[0].sz == 5  # 50 张 × 10% × 0.01 BTC × 开盘价 100


def test_coin_margined_contract_is_rejected_instead_of_using_linear_pnl():
    from btcquant.rules import rules_for

    inverse = replace(swap_instrument(), inst_id="BTC-USD-SWAP")
    with pytest.raises(ValueError, match="USDT"):
        BacktestBroker({inverse.inst_id: inverse}, D(1000))
    with pytest.raises(ValueError, match="USDT"):
        rules_for(inverse)


def test_funding_liquidation_uses_actual_session_end_for_all_statistics():
    from btcquant.desktop_backtest import make_report

    # 1 BTC 在第二天开盘建仓；32H 时结算 20 USDT，权益跌破 5% 维持保证金。
    inst = swap_instrument()
    points = BarSeries(inst.inst_id, "1D", [bar(0), bar(1440), bar(2880)])
    data = MemoryData(points, inst, [FundingRate(T + timedelta(hours=32), D("0.2"))])
    cfg = BacktestConfig(
        inst.inst_id,
        T,
        T + timedelta(days=3),
        timeframe="1D",
        initial_cash=D(24),
        leverage=D(10),
        maintenance_margin_ratio=D("0.05"),
        fees=ZERO_FEES,
        slippage_bps=0,
    )
    r = BacktestEngine(data, EnterOnce(), cfg).run()
    assert r.liquidated and r.metrics["funding"] == 20
    assert r.data_summary["coverage_end"] == int((T + timedelta(hours=32)).timestamp())
    report = make_report(r)
    assert r.metrics["annual_return"] == report["analysis"]["metrics"]["annual_return"]


def test_public_page_iterator_does_not_yield_the_repeated_page(monkeypatch):
    from btcquant import ApiClient, ApiError

    api = ApiClient()
    monkeypatch.setattr(api, "candles", lambda *a, **k: [{"ts": 100}, {"ts": 160}])
    it = api.iter_candles("BTC-USDT", limit=2)
    assert next(it) == {"ts": 100} and next(it) == {"ts": 160}
    with pytest.raises(ApiError, match="分页"):
        next(it)


def test_sql_source_cannot_relabel_raw_minutes_as_five_minute_bars():
    from btcquant import DataClient

    data = DataClient("postgres://unused")
    with pytest.raises(ValueError, match="基础"):
        data.bars("BTC-USDT", T, T + timedelta(hours=1), timeframe="5m", base="5m")


@pytest.mark.parametrize("usdt", [False, True])
@pytest.mark.parametrize("spot", [False, True])
def test_seeded_order_sequences_conserve_cash_positions_fees_and_funding(usdt, spot):
    import random

    rng = random.Random(70241)
    fees = Fees(
        spot_taker=D("0.0007"),
        spot_maker=D("0.0003"),
        swap_taker=D("0.0007"),
        swap_maker=D("0.0003"),
        min_fee=D("0.01"),
    )
    b, inst = broker(usdt=usdt, spot=spot, fees=fees, participation_cap=D("0.2"), slippage_bps=D(3))
    cash, qty, avg, fees_paid, funding_paid = D(10000), D(0), D(0), D(0), D(0)
    fills_seen = 0
    for n in range(1, 161):
        price = D(90 + rng.randrange(21))
        candle = bar(n, str(price), str(20 + rng.randrange(1000)))
        for _ in range(1 + rng.randrange(3)):
            amount = D(1 + rng.randrange(20))
            side = Side.BUY if rng.randrange(2) else Side.SELL
            b.submit(Request(inst.inst_id, side, amount), candle.ts - timedelta(minutes=1))
        fills = b.process_bar(inst.inst_id, candle)
        native_volume = D(0)
        for fill in fills:
            q = fill.sz if not usdt else fill.sz / (fill.px * inst.contract_size)
            native_volume += q
            signed = q * fill.side.sign
            realized = D(0)
            if qty and qty * signed < 0:
                closing = min(abs(qty), abs(signed))
                realized = (fill.px - avg) * closing * inst.contract_size * (1 if qty > 0 else -1)
            new_qty = qty + signed
            if abs(new_qty) < D("1e-24"):
                new_qty = D(0)  # 独立参考账本换算 USDT/价格时的 Decimal 尾差。
            if not qty or qty * signed > 0:
                avg = (avg * abs(qty) + fill.px * abs(signed)) / abs(new_qty)
            elif abs(signed) > abs(qty):
                avg = fill.px
            elif new_qty == 0:
                avg = D(0)
            qty = new_qty
            notional = q * fill.px * inst.contract_size
            fee = max(
                notional * (D("0.0007") if fill.liquidity == "taker" else D("0.0003")), D("0.01")
            )
            cash += (realized if not spot else -signed * fill.px) - fee
            fees_paid += fee
            assert abs(fill.realized_pnl - realized) < D("1e-18")
            assert abs(fill.fee - fee) < D("1e-18")
            assert abs(fill.notional - notional) < D("1e-18")
        assert native_volume <= candle.vol * D("0.2") + D("1e-18")
        if not spot and n % 5 == 0:
            rate = D("0.0001") * (rng.randrange(3) - 1)
            paid = qty * inst.contract_size * price * rate
            b.apply_funding(inst.inst_id, rate, price)
            cash -= paid
            funding_paid += paid
        expected_equity = cash + (qty * price if spot else (price - avg) * qty * inst.contract_size)
        assert abs(b.cash - cash) < D("1e-18")
        assert abs(b.equity({inst.inst_id: price}) - expected_equity) < D("1e-18")
        assert abs(b.fees_paid - fees_paid) < D("1e-18")
        assert abs(b.funding_paid - funding_paid) < D("1e-18")
        reported_qty = b.position(inst.inst_id).sz
        expected_position = qty * price * inst.contract_size if usdt else qty
        assert abs(reported_qty - expected_position) < D("1e-18")
        if spot:
            assert cash >= 0 and qty >= 0
        fills_seen += len(fills)
    assert fills_seen > 60


@pytest.mark.parametrize("source", ["memory", "http", "sql"])
@pytest.mark.parametrize("method", ["bars", "funding"])
def test_data_sources_reject_naive_or_reversed_time_ranges(source, method):
    from btcquant import DataClient, HttpDataClient

    inst = swap_instrument()
    data = {
        "memory": lambda: MemoryData(BarSeries(inst.inst_id, "1m", [bar()]), inst),
        "http": lambda: HttpDataClient("http://127.0.0.1:1", retries=0),
        "sql": lambda: DataClient("postgres://unused"),
    }[source]()
    for start, end in ((T.replace(tzinfo=None), T + timedelta(days=1)), (T + timedelta(days=1), T)):
        with pytest.raises(ValueError):
            getattr(data, method)(inst.inst_id, start, end)


@pytest.mark.parametrize("ddof", [float("nan"), float("inf"), 0.5, True])
def test_standard_deviation_cannot_silently_emit_nan_from_invalid_ddof(ddof):
    from btcquant.indicators import stdev

    with pytest.raises(ValueError, match="ddof"):
        stdev([100, 101, 99], 3, ddof=ddof)


def test_pacific_repeated_hour_keeps_distinct_candles_and_funding_instants():
    from datetime import tzinfo

    class PacificFold(tzinfo):
        # 仅描述本例重复小时的两个真实偏移，不依赖测试机是否装有 IANA 数据。
        def utcoffset(self, at):
            return timedelta(hours=-8 if at.fold else -7)

        def dst(self, at):
            return timedelta(hours=0 if at.fold else 1)

    pacific = PacificFold()
    early = datetime(2026, 11, 1, 1, 30, tzinfo=pacific, fold=0)
    late = early.replace(fold=1)
    inst = swap_instrument()
    bars = BarSeries(inst.inst_id, "1m", [replace(bar(), ts=early), replace(bar(), ts=late)])
    funds = [FundingRate(early, D("0.001")), FundingRate(late, D("0.001"))]
    assert len(bars) == 2 and bars[1].ts - bars[0].ts == timedelta(hours=1)
    data = MemoryData(bars, inst, funds)
    assert len(data.funding(inst.inst_id, early, late)) == 1
    cfg = BacktestConfig(inst.inst_id, early, late)
    assert cfg.end - cfg.start == timedelta(hours=1)
