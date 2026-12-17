"""数据层：周期校验、切片与 pandas 转换。"""

import sys
from datetime import datetime, timedelta, timezone

import pytest
from conftest import D, synthetic_bars

from btcquant import (
    BacktestConfig,
    DataClient,
    aggregate,
    timeframe_minutes,
    validate_timeframe,
)

UTC = timezone.utc
START = datetime(2026, 1, 1, tzinfo=UTC)
END = START + timedelta(days=1)


def test_timeframe_helpers_cover_minutes_hours_and_days():
    assert timeframe_minutes("7m") == 7
    assert timeframe_minutes("1440m") == 1440
    assert timeframe_minutes("2h") == 120
    assert timeframe_minutes("1d") == 1440
    assert validate_timeframe("5m") == "5m"
    assert timeframe_minutes("1w") == 10080
    for bad in ("0m", "1441m", "2w", ""):
        with pytest.raises(ValueError, match="不支持的周期"):
            timeframe_minutes(bad)


def test_slice_keeps_inst_and_timeframe():
    bars = synthetic_bars(10)
    part = bars.slice(bars[2].ts, bars[5].ts)
    assert list(part) == list(bars)[2:5]
    assert part.inst == bars.inst and part.timeframe == bars.timeframe
    assert part.step() == timedelta(minutes=1)


def test_to_pandas_smoke():
    pandas = pytest.importorskip("pandas")
    frame = synthetic_bars(5).to_pandas()
    assert isinstance(frame, pandas.DataFrame)
    assert list(frame.columns) == ["open", "high", "low", "close", "vol", "is_closed"]
    assert frame.index.name == "ts"
    assert str(frame.index.tz) == "UTC"
    assert frame["close"].dtype == float


def test_aggregate_rejects_unsupported_timeframe():
    bars = synthetic_bars(5)
    with pytest.raises(ValueError, match="不支持"):
        aggregate(bars, "1441m")


def test_backtest_config_validates_early_and_coerces_numbers():
    config = BacktestConfig("BTC-USDT", START, END, initial_cash="1000")  # type: ignore[arg-type]
    assert config.initial_cash == D("1000")

    bad = [
        {"initial_cash": D("0")},
        {"initial_cash": "abc"},
        {"slippage_bps": D("-1")},
        {"participation_cap": D("0")},
        {"participation_cap": D("1.1")},
        {"leverage": D("0.5")},
        {"maintenance_margin_ratio": D("1")},
        {"timeframe": "2m2"},
    ]
    for kwargs in bad:
        with pytest.raises(ValueError):
            BacktestConfig("BTC-USDT", START, END, **kwargs)
    with pytest.raises(ValueError, match="晚于"):
        BacktestConfig("BTC-USDT", END, START)
    with pytest.raises(ValueError, match="带时区"):
        BacktestConfig("BTC-USDT", datetime(2026, 1, 1), END)
    with pytest.raises(ValueError, match="inst"):
        BacktestConfig("", START, END)


def test_data_client_explains_missing_driver(monkeypatch):
    monkeypatch.setitem(sys.modules, "psycopg", None)
    client = DataClient("postgresql://user@localhost/db")
    with pytest.raises(RuntimeError, match=r"btcquant\[pg\]"):
        _ = client.conn
