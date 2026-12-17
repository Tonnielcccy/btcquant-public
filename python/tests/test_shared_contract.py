"""Rust 与 Python 消费同一份手工可核算的验收样例。"""
import json
from datetime import datetime, timedelta, timezone
from decimal import Decimal as D
from pathlib import Path

from conftest import spot_instrument, swap_instrument

from btcquant import BacktestConfig, BacktestEngine, Fees, Strategy
from btcquant.data import Bar, BarSeries, FundingRate, MemoryData
from btcquant.timeframes import period_start, shift_open

FIXTURE = json.loads((Path(__file__).parents[2] / "contracts/acceptance.json").read_text())


def test_shared_calendar_boundaries():
    for case in FIXTURE["timeframes"]:
        start = period_start(datetime.fromisoformat(case["at"]), case["period"])
        assert start == datetime.fromisoformat(case["open"])
        assert shift_open(start, case["period"]) == datetime.fromisoformat(case["next"])


def test_shared_usdt_accounting():
    for case in FIXTURE["usdt_round_trips"]:
        inst = swap_instrument() if case["swap"] else spot_instrument()
        t = datetime(2026, 1, 1, tzinfo=timezone.utc)
        prices = [D(case["entry"])] * 3 + [D(case["exit"])] * 2
        bars = BarSeries(inst.inst_id, "1m", [
            Bar(t + timedelta(minutes=n), p, p, p, p, D(10000), True)
            for n, p in enumerate(prices)])

        class RoundTrip(Strategy):
            def on_bar(self, ctx, bar):
                if bar.ts == t:
                    ctx.submit(inst.inst_id, "buy", D(case["amount"]))
                if bar.ts == t + timedelta(minutes=2):
                    ctx.close_position(inst.inst_id)

        rate = D(case["fee_bps"]) / 10000
        data = MemoryData(bars, inst, [FundingRate(t + timedelta(minutes=2), D(case["funding_rate"]))])
        cfg = BacktestConfig(inst.inst_id, t, t + timedelta(minutes=5), order_unit="USDT",
                             slippage_bps=0, participation_cap=1, initial_cash=D(case["capital"]),
                             fees=Fees(spot_maker=rate, spot_taker=rate, swap_maker=rate, swap_taker=rate))
        result = BacktestEngine(data, RoundTrip(), cfg).run()
        assert len(result.fills) == 2
        assert result.equity[-1].position == 0
        assert result.final_equity == D(case["final_cash"])
        assert sum(fill.fee for fill in result.fills) == D(case["fees"])
        assert sum(fill.realized_pnl for fill in result.fills) == D(case["pnl"])
