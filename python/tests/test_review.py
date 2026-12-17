"""Review never guesses missing history, units, or intraminute ordering."""
import copy
import json
from datetime import timedelta

from conftest import FakeData, spot_instrument, synthetic_bars

from btcquant import BacktestConfig, BacktestEngine, Strategy
from btcquant.desktop_backtest import make_report, write_report
from btcquant.review import build_review, prepare_review


def fixture(unit="native"):
    return {
        "schema_version": 1,
        "config": {"inst": "BTC-USDT-SWAP", "timeframe": "1m", "start": "2026-01-01T00:00:00+00:00", "end": "2026-01-01T00:04:00+00:00", "order_unit": unit},
        "data": {"first_ts": 1767225600, "coverage_end": 1767225840}, "fills": [],
    }


def candles():
    return [dict(ts=1767225600 + i * 60, open="100", high="125", low="75", close="100", vol="10") for i in (0, 1, 3)]


def fill(side, size, price="100", ts=1767225600, unit="native"):
    return dict(side=side, size=str(size), price=price, ts=ts, unit=unit,
                fee="1", realized_pnl="0", phase="open", tag="arbitrary", coid="same-order")


def test_native_partial_reverse_and_duplicate_fills_keep_original_indices():
    report = fixture()
    report["fills"] = [fill("buy", 10), fill("sell", 4), fill("sell", 10), fill("buy", 4)]
    original = copy.deepcopy(report)
    review = build_review(report, candles(), "fixture")
    assert [m["index"] for m in review["markers"]] == list(range(4))
    assert [m["action"] for m in review["markers"]] == ["开多", "减多", "平多并开空", "平空"]
    assert [i["long"] for i in review["intervals"]] == [True, False]
    assert all(i["closed"] for i in review["intervals"])
    assert report == original


def test_usdt_reduction_uses_price_ratios_instead_of_subtracting_amounts():
    report = fixture("USDT")
    report["fills"] = [fill("buy", 100, unit="USDT"), fill("sell", 60, "120", unit="USDT"), fill("sell", 60, "120", unit="USDT")]
    review = build_review(report, candles(), "fixture")
    assert [m["action"] for m in review["markers"]] == ["开多", "减多", "平多"]
    assert len(review["intervals"]) == 1 and review["intervals"][0]["closed"]
    report["fills"] = [fill("sell", 100, unit="USDT"), fill("buy", 50, "80", unit="USDT"), fill("buy", 30, "80", unit="USDT")]
    review = build_review(report, candles(), "fixture")
    assert [m["action"] for m in review["markers"]] == ["开空", "减空", "平空"]


def test_gap_never_reassigns_fill_and_open_holding_extends_to_end():
    report = fixture()
    report["fills"] = [fill("buy", 1), fill("buy", 1, ts=1767225720)]
    review = build_review(report, candles(), "fixture")
    assert review["slots"] == [0, 1, 3]
    assert review["markers"][1]["bar_index"] is None
    assert not review["intervals"][0]["closed"]
    assert review["intervals"][0]["end"] == report["data"]["coverage_end"]


def test_old_unknown_units_show_fills_without_inventing_positions():
    report = fixture()
    report["config"].pop("order_unit")
    report["fills"] = [fill("buy", 1)]
    report["fills"][0].pop("unit")
    review = build_review(report, candles(), "fixture")
    assert review["markers"][0]["action"] == "买入"
    assert review["intervals"] == [] and review["warnings"]


def test_saved_actual_candles_and_corruption_do_not_fallback(tmp_path):
    bars = synthetic_bars(10, inst="BTC-USDT")
    data = FakeData(bars, spot_instrument())
    config = BacktestConfig(bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1), timeframe="1m")
    result = BacktestEngine(data, Strategy(), config).run()
    write_report(make_report(result), tmp_path)
    before = (tmp_path / "report.json").read_bytes()
    review = prepare_review(tmp_path, tmp_path / "cache/review.json")
    assert "快照" in review["source"] and len(review["bars"]) == 10
    assert review["bars"][0]["o"] == str(bars[0].open)
    (tmp_path / "market.json.gz").write_bytes(b"corrupt")
    review = prepare_review(tmp_path, tmp_path / "cache/review.json", data)
    assert not review["bars"] and any("校验失败" in w for w in review["warnings"])
    assert (tmp_path / "report.json").read_bytes() == before


def test_old_report_uses_local_service_and_keeps_original(tmp_path):
    bars = synthetic_bars(10, inst="BTC-USDT")
    data = FakeData(bars, spot_instrument())
    config = BacktestConfig(bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1), timeframe="1m")
    report = make_report(BacktestEngine(data, Strategy(), config).run())
    (tmp_path / "report.json").write_text(json.dumps(report), encoding="utf-8")
    before = (tmp_path / "report.json").read_bytes()
    review = prepare_review(tmp_path, tmp_path / "cache/review.json", data)
    assert "补取" in review["source"] and len(review["bars"]) == 10
    assert (tmp_path / "report.json").read_bytes() == before
