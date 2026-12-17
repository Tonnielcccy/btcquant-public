"""完整数据生成统计、日结与有界预览；采样不改变精确指标和明细。"""

import json
from datetime import datetime, timezone
from math import sqrt

import pytest

from btcquant.desktop_backtest import write_report
from btcquant.result_analysis import analyze, sample_equity


def report(prices=(100, 101, 99, 104, 102), equities=None, start=1767225600, step=60):
    equities = equities or prices
    return dict(
        schema_version=1,
        config=dict(inst="BTC-USDT", timeframe=f"{step // 60}m", strategy="test", start="", end=""),
        metrics=dict(
            initial_cash=equities[0],
            final_equity=equities[-1],
            total_return=equities[-1] / equities[0] - 1 if equities[0] else 0.0,
            max_drawdown=0.02,
            sharpe=1.0,
            fees=0,
            funding=0,
            win_rate=0,
            avg_win=0,
            avg_loss=0,
        ),
        data=dict(bars=len(prices)),
        warnings=[],
        equity=[
            dict(
                ts=start + i * step,
                equity=str(eq),
                cash="10",
                position="1",
                price=str(px) if px else None,
                drawdown=0.01,
            )
            for i, (px, eq) in enumerate(zip(prices, equities))
        ],
        fills=[],
        rejections=[],
    )


def test_identical_price_strategy_has_beta_one_and_zero_alpha_excess():
    m = analyze(report())["metrics"]
    assert m["beta"] == pytest.approx(1)
    assert m["alpha"] == pytest.approx(0, abs=1e-9)
    assert m["benchmark_return"] == pytest.approx(0.02)
    assert m["excess_return"] == pytest.approx(0)
    assert m["information_ratio"] is None
    assert m["tracking_error"] == pytest.approx(0)


def test_sortino_uses_all_observations_for_downside_deviation():
    value = analyze(report(prices=(100, 110, 99, 118.8)))["metrics"]["sortino"]
    expected = (0.1 - 0.1 + 0.2) / 3 / sqrt(0.1**2 / 3) * sqrt(365 * 1440)
    assert value == pytest.approx(expected)


@pytest.mark.parametrize("equities", [
    (100, 110, 99, 118.8),
    (100, 100, 90, 90),
    (100, 90, 99),
    (100, 90),
    (100, 110, 121),
    (100, 100, 100),
    (0, 100, 90, 99),
    (-1, 100, 90, 99),
])
def test_sdk_and_report_share_sortino_definition_and_undefined_cases(equities):
    from decimal import Decimal
    from types import SimpleNamespace

    from btcquant.engine import EquityPoint
    from btcquant.metrics import compute, render_text

    r = report(prices=(100,) * len(equities), equities=equities)
    points = [EquityPoint(datetime.fromtimestamp(p["ts"], timezone.utc),
                          Decimal(p["equity"]), Decimal(0), Decimal(0)) for p in r["equity"]]
    broker = SimpleNamespace(fills=[], fees_paid=0, funding_paid=0, turnover=0,
                             realized_pnl=0, rejected=[], liquidated=False)
    metrics = compute(points, broker, Decimal(str(equities[0])), 365 * 1440)
    r["metrics"] = metrics
    actual = analyze(r)["metrics"]["sortino"]
    rets = [b / a - 1 for a, b in zip(equities, equities[1:]) if a > 0]
    downside = sum(min(v, 0) ** 2 for v in rets)
    if len(rets) < 2 or downside == 0:
        assert metrics["sortino"] is None and actual is None
    else:
        expected = sum(rets) / len(rets) / sqrt(downside / len(rets)) * sqrt(365 * 1440)
        assert metrics["sortino"] == pytest.approx(expected)
        assert actual == pytest.approx(expected)
    cfg = SimpleNamespace(inst="BTC-USDT", start=points[0].ts, end=points[-1].ts,
                           timeframe="1m")
    text = render_text(SimpleNamespace(config=cfg, metrics=metrics, gaps=[], liquidated=False))
    assert "索提诺" in text
    json.dumps(metrics, allow_nan=False)


def test_no_prices_never_invents_benchmark_and_zero_variance_is_undefined():
    r = report(prices=(None,) * 4, equities=(100, 101, 99, 102))
    analysis = analyze(r)
    for name in ("benchmark_return", "beta", "alpha", "excess_return", "information_ratio"):
        assert analysis["metrics"][name] is None
    assert analysis["benchmark_start_price"] is None
    assert analyze(report(prices=(100,) * 4))["metrics"]["beta"] is None
    json.dumps(analysis, allow_nan=False)


def test_daily_boundaries_cash_positions_and_fees_follow_selected_timezone():
    start = int(datetime(2026, 1, 1, 15, 59, tzinfo=timezone.utc).timestamp())
    r = report(prices=(100, 101, 102), start=start)
    r["fills"] = [dict(ts=start + 60, fee="0.2", realized_pnl="3")]
    data = analyze(r)
    assert len(data["daily_utc"]) == 1
    assert len(data["daily_beijing"]) == 2
    assert data["daily_beijing"][0]["equity"] == 100
    assert data["daily_beijing"][1]["equity"] == 102
    assert sum(d["pnl"] for d in data["daily_beijing"]) == 2
    assert data["daily_beijing"][1]["fees"] == 0.2
    assert data["daily_beijing"][1]["realized_pnl"] == 3
    assert data["daily_beijing"][1]["position"] == 1


def test_sampling_keeps_strategy_benchmark_excess_drawdown_extremes_and_endpoints():
    r = report(prices=[100] * 10000)
    r["equity"][1234]["equity"] = "20"
    r["equity"][2345]["equity"] = "200"
    r["equity"][3456]["price"] = "300"
    r["equity"][4567]["price"] = "10"
    r["equity"][5678]["drawdown"] = 0.9
    curve = sample_equity(r["equity"], buckets=50)
    assert curve[0] is r["equity"][0] and curve[-1] is r["equity"][-1]
    assert len(curve) <= 450
    for index in (1234, 2345, 3456, 4567, 5678):
        assert r["equity"][index] in curve
    assert all(a["ts"] < b["ts"] for a, b in zip(curve, curve[1:]))
    assert len(r["equity"]) == 10000


def test_full_report_is_preserved_and_preview_is_small_and_separately_indexed(tmp_path):
    r = report(prices=[100] * 10000)
    r["analysis"] = analyze(r)
    before = json.dumps(r, sort_keys=True)
    write_report(r, tmp_path, timings={"engine_ms": 100})
    assert json.dumps(r, sort_keys=True) == before
    full = json.loads((tmp_path / "report.json").read_text(encoding="utf-8"))
    preview = json.loads((tmp_path / "overview.json").read_text(encoding="utf-8"))
    summary = json.loads((tmp_path / "summary.json").read_text(encoding="utf-8"))
    assert len(full["equity"]) == 10000 and full["metrics"] == preview["metrics"]
    assert len(preview["equity"]) <= 1620 and preview["preview"] is True
    assert summary["source_bytes"] == (tmp_path / "report.json").stat().st_size
    assert "equity" not in summary
    assert (tmp_path / "overview.json").stat().st_size < (
        tmp_path / "report.json"
    ).stat().st_size / 4
    assert not list(tmp_path.glob("*.tmp"))
