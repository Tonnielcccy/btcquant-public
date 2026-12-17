"""内存数据源：复用行情、过滤与聚合。"""

from datetime import timedelta
from decimal import Decimal

import pytest
from conftest import FakeData, spot_instrument, swap_instrument, synthetic_bars

from btcquant import BacktestConfig, BacktestEngine, MemoryData, Strategy
from btcquant.data import FundingRate

D = Decimal


def test_memory_data_filters_and_aggregates():
    bars = synthetic_bars(600, inst="BTC-USDT")
    data = MemoryData(bars, spot_instrument())
    start = bars[0].ts
    window = data.bars("BTC-USDT", start, start + timedelta(minutes=60), "5m")

    assert window.timeframe == "5m"
    assert len(window) == 12
    assert all(b.ts >= start for b in window)
    assert all(b.ts < start + timedelta(minutes=60) for b in window)
    assert data.bars("BTC-USDT").timeframe == "1m"
    assert data.series is bars


def test_memory_data_is_reusable_across_backtests():
    bars = synthetic_bars(120, inst="BTC-USDT")
    data = MemoryData(bars, spot_instrument())
    cfg = BacktestConfig(
        "BTC-USDT",
        bars[0].ts,
        bars[-1].ts + timedelta(minutes=1),
        timeframe="1m",
    )

    first = BacktestEngine(data, Strategy(), cfg).run()
    second = BacktestEngine(data, Strategy(), cfg).run()

    assert first.final_equity == second.final_equity
    assert [p.equity for p in first.equity] == [p.equity for p in second.equity]
    assert len(first.equity) == len(second.equity) == 120


def test_memory_data_load_keeps_funding_and_tiers():
    bars = synthetic_bars(120, inst="BTC-USDT-SWAP")
    funding = [FundingRate(bars[10].ts, D("0.0001"))]
    client = FakeData(bars, swap_instrument(), funding)

    data = MemoryData.load(
        client,
        "BTC-USDT-SWAP",
        bars[0].ts,
        bars[-1].ts + timedelta(minutes=1),
        "1m",
    )

    assert data.funding("BTC-USDT-SWAP") == funding
    assert data.position_tiers("BTC-USDT-SWAP") == []
    assert data.instrument("BTC-USDT-SWAP").is_swap


def test_memory_data_rejects_another_instrument():
    bars = synthetic_bars(30, inst="BTC-USDT")
    data = MemoryData(bars, spot_instrument())

    with pytest.raises(KeyError):
        data.bars("BTC-USDT-SWAP")
    with pytest.raises(KeyError):
        data.instrument("BTC-USDT-SWAP")
    with pytest.raises(KeyError):
        data.funding("BTC-USDT-SWAP")
    with pytest.raises(KeyError):
        data.position_tiers("BTC-USDT-SWAP")
