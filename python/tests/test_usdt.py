from datetime import timedelta
from decimal import Decimal

import pytest
from conftest import FakeData, jagged_bars, swap_instrument

from btcquant import BacktestConfig, BacktestEngine, Fees, Side, Strategy
from btcquant.inspect_script import inspect_script
from btcquant.simulation import ACTIVE_SIMULATION
from btcquant.usdt import apply_trade

D = Decimal


@pytest.mark.parametrize(
    "sign,exit,expected", [(1, "110", "10"), (-1, "90", "10"), (1, "90", "-10"), (-1, "110", "-10")]
)
def test_all_usdt_pnl_follows_investment_return(sign, exit, expected):
    cost, avg, pnl = apply_trade(D(0), D(0), sign, D(100), D(100))
    close_amount = abs(cost) * D(exit) / avg
    cost, avg, pnl = apply_trade(cost, avg, -sign, close_amount, D(exit))
    assert cost == avg == 0 and pnl == D(expected)


def test_partial_close_and_reversal_preserve_money_cost_and_realized_pnl():
    cost, avg, pnl = apply_trade(D(100), D(100), -1, D(165), D(110))
    assert cost == D(-55) and avg == 110 and pnl == 10


def test_config_inspection_reads_main_without_account_or_code_after_backtest(tmp_path):
    path = tmp_path / "strategy.py"
    path.write_text(
        """
from datetime import datetime,timezone
from btcquant import backtest,SimulationSettings
def strategy(ctx,bar): ctx.buy('100')
if __name__=='__main__':
    backtest('BTC-USDT',datetime(2026,1,1,tzinfo=timezone.utc),datetime(2026,1,2,tzinfo=timezone.utc),strategy,cash='12345',timeframe='1m',order_unit='USDT',simulation=SimulationSettings(warmup=37))
    raise AssertionError('preview must not execute code after the captured backtest')
""",
        encoding="utf-8",
    )
    result = inspect_script(path)
    assert result["script_config"]["initial_cash"] == 12345 and result["simulation"]["warmup"] == 37
    assert ACTIVE_SIMULATION.get() is None


def test_usdt_historical_broker_accepts_amount_without_contract_lot():
    class Fixed(Strategy):
        def on_bar(self, ctx, bar):
            if not ctx.state.get("sent"):
                ctx.submit("BTC-USDT-SWAP", Side.BUY, "123.456789")
                ctx.state["sent"] = True

    bars = jagged_bars([D(100)] * 4)
    data = FakeData(bars, swap_instrument())
    cfg = BacktestConfig(
        bars.inst,
        bars[0].ts,
        bars[-1].ts + timedelta(minutes=1),
        order_unit="USDT",
        include_funding=False,
        use_position_tiers=False,
        slippage_bps=0,
        fees=Fees(swap_taker=0),
    )
    result = BacktestEngine(data, Fixed(), cfg).run()
    assert result.fills[0].sz == D("123.456789") and result.fills[0].unit == "USDT"
    assert result.fills[0].notional == D("123.456789")
    assert result.final_equity == 10000
