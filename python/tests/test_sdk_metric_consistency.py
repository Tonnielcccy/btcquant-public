"""统计定义使用可手算区间，而非仅比较两份实现是否相同。"""

from datetime import datetime, timedelta, timezone
from decimal import Decimal
from math import sqrt
from types import SimpleNamespace

import pytest

from btcquant.engine import EquityPoint, _bars_per_year
from btcquant.metrics import compute
from btcquant.result_analysis import analyze
from btcquant.timeframes import shift_open

D = Decimal
UTC = timezone.utc
T = datetime(2026, 1, 1, tzinfo=UTC)


def stats(values, times, period="1m"):
    points = [EquityPoint(ts, D(str(v)), D(str(v)), D(0), D(100)) for ts, v in zip(times, values)]
    broker = SimpleNamespace(
        fills=[],
        fees_paid=0,
        funding_paid=0,
        turnover=0,
        realized_pnl=0,
        rejected=[],
        liquidated=False,
    )
    metrics = compute(
        points,
        broker,
        D(str(values[0])),
        _bars_per_year(period),
        coverage_end=shift_open(times[-1], period),
    )
    r = {
        "config": {"timeframe": period},
        "metrics": metrics,
        "fills": [],
        "rejections": [],
        "equity": [
            {
                "ts": int(p.ts.timestamp()),
                "equity": str(p.equity),
                "cash": str(p.cash),
                "position": "0",
                "price": "100",
            }
            for p in points
        ],
    }
    return metrics, analyze(r)["metrics"]


def test_calmar_uses_compound_annual_return_not_cumulative_return():
    times = [
        T,
        datetime(2026, 12, 31, tzinfo=UTC),
        datetime(2027, 1, 1, tzinfo=UTC),
        datetime(2027, 12, 31, tzinfo=UTC),
    ]
    m, _ = stats([100, 110, 99, 121], times, "1D")
    assert m["annual_return"] == pytest.approx(0.1)
    assert m["max_drawdown"] == pytest.approx(0.1)
    assert m["calmar"] == pytest.approx(1.0)


@pytest.mark.parametrize("period", ["7m", "11m", "7H", "1M", "1Y"])
def test_sdk_and_report_share_fractional_period_and_calendar_annualization(period):
    times = [shift_open(T, period, i) for i in range(4)]
    m, report = stats([100, 110, 99, 118.8], times, period)
    if report["annual_return"] is None:
        assert m["annual_return"] is None
    else:
        assert m["annual_return"] == pytest.approx(report["annual_return"], rel=1e-12)
    assert m["sortino"] == pytest.approx(report["sortino"], rel=1e-12)


def test_no_drawdown_has_no_calmar_and_two_returns_suffice_for_sample_stddev():
    times = [T + timedelta(minutes=i) for i in range(3)]
    m, _ = stats([100, 110, 99], times)
    assert m["volatility"] == pytest.approx(sqrt(0.02) * sqrt(365 * 1440))
    m, _ = stats([100, 110, 121], times)
    assert m["calmar"] is None


def test_seven_complete_daily_bars_are_not_a_short_sample():
    m, _ = stats([100] * 7, [T + timedelta(days=i) for i in range(7)], "1D")
    assert m["short_sample"] is False
