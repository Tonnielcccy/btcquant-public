"""函数式 API 与 OKX 现货/永续规则测试。"""

from datetime import datetime, timedelta, timezone
from decimal import Decimal

import pytest
from conftest import FakeData, spot_instrument, swap_instrument, synthetic_bars

from btcquant import (
    backtest,
    buy_and_hold,
    fetch_bars,
    get_instrument,
    market_rules,
)
from btcquant.strategy import StrategyViolation

UTC = timezone.utc
START = datetime(2026, 1, 1, 0, 0, tzinfo=UTC)
END = START + timedelta(hours=2)


def spot_data() -> FakeData:
    return FakeData(synthetic_bars(120, start=START, inst="BTC-USDT"), spot_instrument())


def swap_data() -> FakeData:
    return FakeData(
        synthetic_bars(120, start=START, inst="BTC-USDT-SWAP"), swap_instrument()
    )


def test_function_backtest_needs_no_strategy_class():
    def strategy(ctx, bar):
        ctx.state.setdefault("seen", 0)
        ctx.state["seen"] += 1
        if ctx.state["seen"] == 1:
            ctx.buy("0.01")

    result = backtest("BTC-USDT", START, END, strategy, timeframe="1m", data=spot_data())

    assert result.config.inst == "BTC-USDT"
    assert result.config.leverage == Decimal("1")
    assert result.config.include_funding is False
    assert result.config.allow_liquidation is False
    assert result.config.use_position_tiers is False
    assert len(result.fills) == 1
    assert result.fills[0].sz == Decimal("0.01")
    assert result.metrics["bars"] == 120


def test_spot_rejects_leverage_and_funding():
    def strategy(ctx, bar):
        pass

    with pytest.raises(ValueError, match="现货.*杠杆"):
        backtest("BTC-USDT", START, END, strategy, data=spot_data(), leverage="2")

    with pytest.raises(ValueError, match="现货.*资金费"):
        backtest("BTC-USDT", START, END, strategy, data=spot_data(), include_funding=True)

    with pytest.raises(ValueError, match="现货.*强平"):
        backtest("BTC-USDT", START, END, strategy, data=spot_data(), allow_liquidation=True)


def test_swap_defaults_and_leverage_cap():
    def strategy(ctx, bar):
        pass

    result = backtest(
        "BTC-USDT-SWAP", START, END, strategy, data=swap_data(), leverage="20"
    )
    assert result.config.include_funding is True
    assert result.config.allow_liquidation is True
    assert result.config.use_position_tiers is True

    with pytest.raises(ValueError, match="最大杠杆"):
        backtest(
            "BTC-USDT-SWAP", START, END, strategy, data=swap_data(), leverage="101"
        )


def test_spot_sell_cannot_exceed_holdings():
    def strategy(ctx, bar):
        if not ctx.state.get("bought"):
            ctx.buy("0.01")
            ctx.state["bought"] = True
        elif not ctx.state.get("sold"):
            ctx.sell("0.02")
            ctx.state["sold"] = True

    result = backtest("BTC-USDT", START, END, strategy, timeframe="1m", data=spot_data())

    assert any("现货可卖数量不足" in o.reject_reason for o in result.rejected)


def test_function_source_is_checked_for_wall_clock():
    def bad_strategy(ctx, bar):
        datetime.now()

    with pytest.raises(StrategyViolation, match="datetime.now"):
        backtest("BTC-USDT", START, END, bad_strategy, data=spot_data())


def test_buy_and_hold_and_helpers():
    result = buy_and_hold(
        "BTC-USDT",
        START,
        END,
        "0.01",
        timeframe="1m",
        data=spot_data(),
    )
    assert len(result.fills) == 1

    bars = fetch_bars("BTC-USDT", START, END, "5m", data=spot_data())
    assert bars.timeframe == "5m"
    assert len(bars) > 0

    inst = get_instrument("BTC-USDT", data=spot_data())
    rules = market_rules("BTC-USDT", data=spot_data())
    assert inst.inst_type == "SPOT"
    assert rules.size_unit == "base"
    assert rules.can_short is False
    assert rules.supports_leverage is False
