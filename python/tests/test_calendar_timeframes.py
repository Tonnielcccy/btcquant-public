from datetime import datetime, timedelta, timezone
from decimal import Decimal

import pytest

from btcquant.data import Bar, BarSeries, aggregate, timeframe_minutes
from btcquant.timeframes import period_start, shift_open, periods_per_year

UTC = timezone.utc


def daily(start, count):
    return BarSeries("BTC-USDT", "1D", [
        Bar(start + timedelta(days=i), Decimal(100), Decimal(101), Decimal(99),
            Decimal(100), Decimal(1), True) for i in range(count)
    ])


def test_calendar_month_and_year_use_actual_leap_year_lengths():
    bars = daily(datetime(2024, 1, 1, tzinfo=UTC), 366)
    months = aggregate(bars, "1M")
    assert len(months) == 12
    assert months[1].vol == Decimal(29)
    assert all(bar.is_closed for bar in months)
    year = aggregate(months, "1Y")
    assert len(year) == 1 and year[0].vol == Decimal(366) and year[0].is_closed
    assert months.gaps() == [], "31 天月份不能被误报为月线缺口"
    assert months.step(months[1].ts) == timedelta(days=29)
    assert periods_per_year("1M") == 12 and periods_per_year("1Y") == 1


def test_missing_days_or_months_do_not_form_a_closed_calendar_bar():
    bars = daily(datetime(2024, 2, 1, tzinfo=UTC), 29)
    missing = BarSeries(bars.inst, "1D", list(bars)[:10] + list(bars)[11:])
    assert not aggregate(missing, "1M")[0].is_closed
    months = aggregate(daily(datetime(2024, 1, 1, tzinfo=UTC), 366), "1M")
    missing_month = BarSeries(months.inst, "1M", list(months)[:1] + list(months)[2:])
    assert not aggregate(missing_month, "1Y")[0].is_closed
    assert missing_month.gaps()[0][2] == 1


def test_week_is_monday_utc_and_new_presets_keep_minute_month_distinct():
    weeks = aggregate(daily(datetime(2024, 1, 1, tzinfo=UTC), 14), "1W")
    assert len(weeks) == 2 and all(bar.vol == Decimal(7) and bar.is_closed for bar in weeks)
    assert all(bar.ts.weekday() == 0 for bar in weeks)
    assert period_start(datetime(2024, 2, 29, 23, tzinfo=UTC), "1M") == datetime(2024, 2, 1, tzinfo=UTC)
    assert shift_open(datetime(2024, 12, 1, tzinfo=UTC), "1M") == datetime(2025, 1, 1, tzinfo=UTC)
    for tf in ("1m", "5m", "10m", "30m", "1H", "5H", "1D", "5D", "1W", "1M", "1Y"):
        assert timeframe_minutes(tf) > 0
    assert timeframe_minutes("1m") != timeframe_minutes("1M")
    with pytest.raises(ValueError):
        aggregate(weeks, "1M")
