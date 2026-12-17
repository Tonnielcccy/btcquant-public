"""Hand-computable minute clock, mark risk and conditional order regressions."""

from datetime import datetime, timedelta, timezone
from decimal import Decimal as D

import pytest
from conftest import swap_instrument

from btcquant import BacktestConfig, BacktestEngine, Fees, Strategy
from btcquant.broker import BacktestBroker, OrderType, Request, Side
from btcquant.data import Bar, BarSeries, FundingRate, MemoryData
from btcquant.desktop_backtest import make_report

T = datetime(2026, 1, 1, tzinfo=timezone.utc)
I = swap_instrument()
FREE = Fees(swap_maker=0, swap_taker=0)


def bar(n, p="100", *, low=None, high=None, close=None):
    return Bar(
        T + timedelta(minutes=n), D(p), D(high or p), D(low or p), D(close or p), D("100000"), True
    )


class Entry(Strategy):
    def on_bar(self, ctx, b):
        if b.ts == T:
            ctx.submit(I.inst_id, "buy", 100, tag="entry")


class Bracket(Entry):
    def on_fill(self, ctx, f):
        if f.tag == "entry":
            ctx.submit(I.inst_id, "sell", 100, type="stop", px="95", reduce_only=True, tag="sl")
            ctx.submit(I.inst_id, "sell", 100, type="limit", px="105", reduce_only=True, tag="tp")


def run(strategy=None, bars=None, marks=None, funds=(), **options):
    bars = bars or [bar(n) for n in range(4)]
    data = MemoryData(
        BarSeries(I.inst_id, "1m", bars),
        I,
        funds,
        mark_bars=BarSeries(I.inst_id, "1m", marks) if marks is not None else None,
    )
    cfg = BacktestConfig(
        I.inst_id,
        T,
        bars[-1].ts + timedelta(minutes=1),
        fees=FREE,
        slippage_bps=options.pop("slippage_bps", 0),
        participation_cap=1,
        use_position_tiers=False,
        execution_mode="minute",
        **options,
    )
    return BacktestEngine(data, strategy or Entry(), cfg).run()


def test_mark_funding_and_equity_are_independent_of_trade_price():
    r = run(
        marks=[bar(n, "110") for n in range(4)],
        funds=[FundingRate(T + timedelta(minutes=2), D(".01"))],
    )
    assert r.metrics["funding"] == 1.1
    assert r.final_equity == D("10008.90")
    assert r.fills[0].px == 100
    assert r.data_summary["funding_price_approximations"] == 0
    assert "代理价格" not in " ".join(make_report(r)["warnings"])


def test_entry_fill_can_attach_stop_for_rest_of_same_minute():
    r = run(Bracket(), [bar(0), bar(1, low="90", high="110"), bar(2)])
    assert [(f.tag, f.phase) for f in r.fills] == [("entry", "open"), ("sl", "intrabar")]
    assert r.fills[0].ts == r.fills[1].ts == T + timedelta(minutes=1)
    assert r.fills[-1].px == 95
    assert r.data_summary["intrabar_ambiguities"] == 1
    assert not r.rejected


def test_take_profit_at_known_open_precedes_later_stop():
    r = run(Bracket(), [bar(0), bar(1), bar(2, "110", low="90"), bar(3)])
    assert [f.tag for f in r.fills] == ["entry", "tp"]
    assert r.fills[-1].phase == "open" and r.fills[-1].px == 105
    assert r.fills[-1].liquidity == "maker"


def test_minute_order_beats_later_stop_inside_strategy_bar():
    bars = [bar(n) for n in range(15)]
    bars[6] = bar(6, high="106")
    bars[8] = bar(8, low="90")
    r = run(Bracket(), bars, timeframe="5m")
    assert [(f.tag, f.ts) for f in r.fills] == [
        ("entry", T + timedelta(minutes=5)),
        ("tp", T + timedelta(minutes=6)),
    ]
    assert r.data_summary["signal_bars"] == 3
    assert len(r.equity) == 15


class IntrabarEntry(Strategy):
    def on_bar(self, ctx, b):
        if b.ts == T:
            ctx.submit(I.inst_id, "buy", 100, type="stop", px=105, tag="entry")

    def on_fill(self, ctx, f):
        if f.tag == "entry":
            ctx.submit(I.inst_id, "sell", 100, type="stop", px=95, reduce_only=True, tag="sl")


def test_unknown_intrabar_fill_children_cannot_use_earlier_minute_range():
    r = run(IntrabarEntry(), [bar(0), bar(1, low="90", high="110"), bar(2)])
    assert [f.tag for f in r.fills] == ["entry"]
    assert r.fills[0].phase == "intrabar"


@pytest.mark.parametrize("usdt", [False, True])
def test_mark_only_intrabar_crash_triggers_liquidation_at_trade_execution(usdt):
    class SmallEntry(Strategy):
        def on_bar(self, ctx, b):
            if b.ts == T:
                ctx.submit(I.inst_id, "buy", 100)

    r = run(
        SmallEntry(),
        marks=[bar(0), bar(1), bar(2, low="1"), bar(3)],
        initial_cash=D(10),
        leverage=20,
        order_unit="USDT" if usdt else "native",
    )
    assert r.liquidated
    assert r.fills[-1].tag == "liquidation" and r.fills[-1].phase == "intrabar"
    assert r.fills[-1].px == 100  # mark is only the risk trigger, last trade never moved


def test_stop_precedes_later_liquidation_threshold_on_adverse_path():
    r = run(
        Bracket(),
        [bar(0), bar(1, low="80"), bar(2)],
        marks=[bar(0), bar(1, low="80"), bar(2)],
        initial_cash=D(10),
        leverage=20,
    )
    assert not r.liquidated
    assert r.fills[-1].tag == "sl" and r.final_equity == 5


def test_mark_stop_uses_mark_trigger_and_trade_execution():
    class MarkStop(Entry):
        def on_fill(self, ctx, f):
            if f.tag == "entry":
                ctx.submit(
                    I.inst_id,
                    "sell",
                    100,
                    type="stop",
                    px=95,
                    reduce_only=True,
                    trigger_source="mark",
                    tag="sl",
                )

    r = run(MarkStop(), marks=[bar(0), bar(1, low="90"), bar(2), bar(3)])
    assert r.fills[-1].tag == "sl" and r.fills[-1].px == 100


@pytest.mark.parametrize("marks", [None, [], [bar(0), bar(2), bar(3)]])
def test_required_marks_fail_on_absence_or_gap(marks):
    with pytest.raises(ValueError, match="标记价格"):
        run(marks=marks, mark_price_mode="required")


def test_partial_marks_auto_does_not_silently_fall_back():
    with pytest.raises(ValueError, match="标记价格存在缺口"):
        run(marks=[bar(0)])


def test_strict_minute_replay_rejects_missing_trade_minute():
    with pytest.raises(ValueError, match="缺少成交行情"):
        run(bars=[bar(0), bar(2), bar(3)])


def test_legacy_snapshot_cannot_claim_strict_minute_replay():
    data = MemoryData(BarSeries(I.inst_id, "4H", [bar(0)]), I)
    cfg = BacktestConfig(
        I.inst_id, T, T + timedelta(hours=4), timeframe="4H", execution_mode="minute"
    )
    with pytest.raises(ValueError, match="严格回放"):
        BacktestEngine(data, Entry(), cfg).run()


def test_report_uses_execution_frequency_for_sortino():
    bars = [bar(n, str(100 + (n % 3) * 2)) for n in range(15)]
    r = run(bars=bars, timeframe="5m")
    report = make_report(r)
    assert r.metrics["sortino"] is not None
    assert report["analysis"]["metrics"]["sortino"] == r.metrics["sortino"]


def test_open_fill_callback_can_cancel_other_open_order():
    b = BacktestBroker({I.inst_id: I}, D(10000), fees=FREE, slippage_bps=0, participation_cap=1)
    a = b.submit(Request(I.inst_id, Side.BUY, D(1)), T)
    c = b.submit(Request(I.inst_id, Side.BUY, D(1)), T)
    fills = b.process_bar(I.inst_id, bar(1), chronological=True, on_fill=lambda f: b.cancel(c.coid))
    assert [f.coid for f in fills] == [a.coid]


def test_minute_history_prefix_is_invariant():
    bars = [bar(n) for n in range(15)]
    marks = [bar(n, "101") for n in range(15)]
    full = run(Bracket(), bars, marks, timeframe="5m")
    prefix = run(Bracket(), bars[:10], marks[:10], timeframe="5m")
    assert full.equity[:10] == prefix.equity
    assert [f for f in full.fills if f.ts < T + timedelta(minutes=10)] == prefix.fills


@pytest.mark.parametrize("unit", ["native", "USDT"])
def test_liquidation_can_precede_a_more_distant_stop(unit):
    r = run(
        Bracket(),
        [bar(0), bar(1, low="95"), bar(2)],
        marks=[bar(0), bar(1, low="80"), bar(2)],
        initial_cash=D(10),
        leverage=20,
        order_unit=unit,
    )
    assert r.liquidated
    assert r.fills[-1].tag == "liquidation"
    assert D(95) < r.fills[-1].px < D(100)


def test_mark_trigger_cannot_silently_use_trade_data_in_legacy_mode():
    b = BacktestBroker({I.inst_id: I}, D(10000), fees=FREE)
    b.submit(
        Request(I.inst_id, Side.SELL, D(1), type=OrderType.STOP, px=D(95), trigger_source="mark"), T
    )
    with pytest.raises(ValueError, match="标记价格"):
        b.process_bar(I.inst_id, bar(1, low="90"))


@pytest.mark.parametrize("unit", ["native", "USDT"])
def test_liquidation_slippage_is_charged_once(unit):
    r = run(
        marks=[bar(0), bar(1), bar(2, low="1"), bar(3)],
        initial_cash=D(10),
        leverage=20,
        order_unit=unit,
        slippage_bps=D(10),
    )
    assert r.liquidated
    assert r.fills[-1].px == D("99.9")


def test_minute_content_hash_changes_when_mark_data_changes():
    a = run(marks=[bar(n, "101") for n in range(4)])
    b = run(marks=[bar(n, "102") for n in range(4)])
    assert a.data_summary["trade_sha256"] == b.data_summary["trade_sha256"]
    assert a.data_summary["mark_sha256"] != b.data_summary["mark_sha256"]


def test_open_liquidation_terminal_benchmark_cannot_use_future_close():
    r = run(
        bars=[bar(0), bar(1), bar(2, "90", high="150", close="150"), bar(3)],
        marks=[bar(0), bar(1), bar(2, "80", high="160", close="160"), bar(3)],
        initial_cash=D(10),
        leverage=20,
    )
    assert r.liquidated and r.fills[-1].phase == "open"
    assert r.equity[-1].price == 90
    assert r.data_summary["coverage_end"] == int((T + timedelta(minutes=2)).timestamp())


def test_resting_limits_at_same_path_extreme_are_all_maker():
    b = BacktestBroker({I.inst_id:I},D(10000),fees=FREE,slippage_bps=0,participation_cap=1)
    for _ in range(2):
        b.submit(Request(I.inst_id,Side.SELL,D(1),type=OrderType.LIMIT,px=D(105)),T)
    fills = b.process_bar(I.inst_id,bar(1,high="105"),chronological=True)
    assert len(fills) == 2
    assert all(f.px == 105 and f.liquidity == "maker" for f in fills)


def test_resting_limit_gapped_next_minute_keeps_maker_limit_price():
    b = BacktestBroker({I.inst_id:I},D(10000),fees=FREE,slippage_bps=0,participation_cap=1)
    b.submit(Request(I.inst_id,Side.SELL,D(1),type=OrderType.LIMIT,px=D(105)),T)
    assert not b.process_bar(I.inst_id,bar(1),chronological=True)
    fill = b.process_bar(I.inst_id,bar(2,"110"),chronological=True)[0]
    assert fill.px == 105 and fill.liquidity == "maker"
