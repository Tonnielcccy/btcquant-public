"""绩效指标的边界值与新增字段。"""

import json
import math
from datetime import datetime, timedelta, timezone
from decimal import Decimal
from types import SimpleNamespace

import pytest

from btcquant.engine import EquityPoint
from btcquant.metrics import compute

UTC = timezone.utc
D = Decimal


def points(equities):
    start = datetime(2026, 1, 1, tzinfo=UTC)
    return [
        EquityPoint(start + timedelta(minutes=i), D(str(value)), D("0"), D("0"))
        for i, value in enumerate(equities)
    ]


def price_points(equities, prices):
    start = datetime(2026, 1, 1, tzinfo=UTC)
    return [
        EquityPoint(start + timedelta(minutes=i), D(str(value)), D("0"), D("0"), D(str(price)))
        for i, (value, price) in enumerate(zip(equities, prices))
    ]


def fake_broker(pnls=(), **overrides):
    values = dict(
        fills=[SimpleNamespace(realized_pnl=D(str(p))) for p in pnls],
        fees_paid=D("1"),
        funding_paid=D("0"),
        turnover=D("100"),
        realized_pnl=D("-5"),
        rejected=[],
        liquidated=False,
    )
    values.update(overrides)
    return SimpleNamespace(**values)


def test_trade_statistics_and_json_safety():
    metrics = compute(
        points([1000, 990, 980, 990, 970, 960]),
        fake_broker([-1, -2, 3, -4, -5, -6]),
        D("1000"),
        525_600,
    )
    assert metrics["closed_trades"] == 6
    assert metrics["win_rate"] == 1 / 6
    assert metrics["max_consecutive_losses"] == 3
    assert metrics["profit_factor"] == 1 / 6
    assert metrics["avg_win"] == 3.0
    assert metrics["avg_loss"] == -3.6
    assert metrics["avg_loss_abs"] == 3.6
    assert metrics["expectancy"] == -2.5
    assert metrics["total_return"] == pytest.approx(-0.04)
    assert metrics["annual_return"] is not None
    assert metrics["max_drawdown"] == pytest.approx(0.04)
    assert metrics["calmar"] == pytest.approx(-25.0)  # 此极短样本的复合年化近似 -100%，再除以 4% 回撤。
    assert metrics["longest_drawdown_bars"] == 5
    assert metrics["mdd_start"].startswith("2026-01-01")
    for value in metrics.values():
        if isinstance(value, float):
            assert math.isfinite(value)
    json.dumps(metrics, allow_nan=False)


def test_zero_initial_cash_and_no_trades_do_not_divide_by_zero():
    metrics = compute(points([0, 0, 0]), fake_broker(turnover=D("0")), D("0"), 525_600)
    assert metrics["total_return"] == 0.0
    assert metrics["return_on_turnover"] == 0.0
    assert metrics["win_rate"] == 0.0
    assert metrics["profit_factor"] == 0.0
    json.dumps(metrics, allow_nan=False)


def test_empty_curve_returns_note():
    assert compute([], fake_broker(), D("1000"), 525_600) == {"note": "没有净值点"}


def test_short_sample_flag_uses_elapsed_days():
    metrics = compute(points([1000, 1001, 1000.5]), fake_broker(), D("1000"), 525_600)
    assert metrics["short_sample"] is True
    assert metrics["best_bar"] > 0 and metrics["worst_bar"] < 0


def test_benchmark_and_relative_metrics_from_equity_prices():
    metrics = compute(
        price_points([1000, 1010, 1005, 1020], [100, 110, 105, 115]),
        fake_broker([]),
        D("1000"),
        525_600,
    )
    assert metrics["benchmark_return"] == pytest.approx(0.15)
    assert metrics["excess_return"] == pytest.approx(0.02 - 0.15)
    assert metrics["benchmark_volatility"] > 0
    assert metrics["beta"] is not None
    assert metrics["alpha"] is not None
    assert metrics["tracking_error"] is not None and metrics["tracking_error"] > 0
    assert metrics["information_ratio"] is not None
    json.dumps(metrics, allow_nan=False)


def test_benchmark_keys_are_none_without_prices():
    metrics = compute(points([1000, 1010]), fake_broker([]), D("1000"), 525_600)
    for key in (
        "benchmark_return",
        "benchmark_volatility",
        "excess_return",
        "alpha",
        "beta",
        "tracking_error",
        "information_ratio",
    ):
        assert metrics[key] is None
    json.dumps(metrics, allow_nan=False)


def test_profit_factor_is_none_when_there_are_no_losing_trades():
    metrics = compute(points([1000, 1010]), fake_broker([1, 2, 3]), D("1000"), 525_600)
    assert metrics["profit_factor"] is None
    assert metrics["avg_win"] == 2.0
    assert metrics["avg_loss"] == 0.0
    assert metrics["avg_loss_abs"] == 0.0
    json.dumps(metrics, allow_nan=False)


def test_render_text_is_exported_at_package_level():
    from btcquant import render_text

    assert callable(render_text)
