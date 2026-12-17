"""报告读取、检索与比较。"""

import hashlib
import json
import shutil
from datetime import timedelta
from decimal import Decimal

import pytest
from conftest import D, FakeData, spot_instrument, synthetic_bars

from btcquant import (
    BacktestConfig,
    BacktestEngine,
    ReportError,
    Strategy,
    compare_reports,
    default_reports_root,
    equity_curve,
    fills_rows,
    latest_report,
    list_reports,
    load_report,
    save_backtest,
    summary,
)
from btcquant.desktop_backtest import make_report


def build_report(root, name="r1"):
    bars = synthetic_bars(30, inst="BTC-USDT")
    result = BacktestEngine(
        FakeData(bars, spot_instrument()),
        Strategy(),
        BacktestConfig(
            inst="BTC-USDT",
            start=bars[0].ts,
            end=bars[-1].ts + timedelta(minutes=1),
            initial_cash=D("1000"),
            timeframe="1m",
        ),
    ).run()
    return save_backtest(
        result,
        strategy_name="Hold",
        parameters={"lookback": 3},
        folder=root / name,
    )


def test_reports_can_be_listed_loaded_and_compared(tmp_path):
    first = build_report(tmp_path, "r1")
    second = tmp_path / "r2"
    shutil.copytree(first, second)

    infos = list_reports(tmp_path)
    assert len(infos) == 2
    assert {info.strategy for info in infos} == {"Hold"}
    assert {info.inst for info in infos} == {"BTC-USDT"}
    assert all(info.fills == 0 and info.bars == 30 for info in infos)

    report = load_report(first)
    assert report["schema_version"] == 1
    assert summary(report)["strategy"] == "Hold"
    assert len(equity_curve(report)) == 30
    assert isinstance(equity_curve(report)[0][1], Decimal)
    assert fills_rows(report) == []

    comparison = compare_reports(report, report)
    assert comparison["metrics"]["total_return"]["delta"] == 0.0
    assert comparison["metrics"]["benchmark_return"]["delta"] == 0.0
    assert comparison["base"]["strategy"] == "Hold"


def test_latest_report_follows_modification_time(tmp_path):
    older = build_report(tmp_path, "older")
    newer = build_report(tmp_path, "newer")
    import os
    import time

    past = time.time() - 60
    os.utime(older / "report.json", (past, past))
    assert latest_report(tmp_path).folder.name == "newer"
    assert list_reports(tmp_path, limit=1)[0].folder.name == "newer"
    assert newer.exists()


def test_corrupted_report_is_skipped_but_others_load(tmp_path):
    build_report(tmp_path, "good")
    bad = tmp_path / "bad"
    bad.mkdir()
    (bad / "report.json").write_text("{not json", encoding="utf-8")
    infos = list_reports(tmp_path)
    assert [info.folder.name for info in infos] == ["good"]
    with pytest.raises(ReportError, match="读取报告失败"):
        load_report(bad)


def test_version_mismatch_and_missing_report_raise(tmp_path):
    folder = build_report(tmp_path, "r1")
    path = folder / "report.json"
    report = json.loads(path.read_text(encoding="utf-8"))
    report["schema_version"] = 2
    path.write_text(json.dumps(report), encoding="utf-8")
    with pytest.raises(ReportError, match="版本不兼容"):
        load_report(folder)
    with pytest.raises(ReportError, match="报告不存在"):
        load_report(tmp_path / "nope")


def test_missing_root_returns_empty_and_env_is_respected(tmp_path, monkeypatch):
    assert list_reports(tmp_path / "missing") == []
    assert latest_report(tmp_path / "missing") is None
    monkeypatch.setenv("BTCQUANT_REPORTS", str(tmp_path))
    assert default_reports_root() == tmp_path
    build_report(tmp_path, "r1")
    assert len(list_reports()) == 1


def test_report_metadata_has_version_strategy_hash_and_data_fingerprint():
    bars = synthetic_bars(30, inst="BTC-USDT")
    result = BacktestEngine(
        FakeData(bars, spot_instrument()),
        Strategy(),
        BacktestConfig(
            inst="BTC-USDT",
            start=bars[0].ts,
            end=bars[-1].ts + timedelta(minutes=1),
            initial_cash=D("1000"),
            timeframe="1m",
        ),
    ).run()

    source = "class Hold: pass"
    report = make_report(
        result,
        strategy_name="Hold",
        parameters={"lookback": 3},
        strategy_source=source,
    )
    meta = report["metadata"]
    assert meta["strategy_hash"] == hashlib.sha256(source.encode()).hexdigest()
    assert meta["strategy_source_bytes"] == len(source.encode())
    assert meta["parameters_hash"] == hashlib.sha256(
        json.dumps({"lookback": 3}, sort_keys=True, ensure_ascii=False).encode()
    ).hexdigest()
    assert meta["data_fingerprint"]["inst"] == "BTC-USDT"
    assert meta["data_fingerprint"]["bars"] == 30
    assert meta["data_fingerprint"]["gaps"] == 0
    assert "system_time" not in meta

    again = make_report(
        result,
        strategy_name="Hold",
        parameters={"lookback": 3},
        strategy_source=source,
    )
    assert again["metadata"] == meta


def test_save_backtest_accepts_extra_metadata(tmp_path):
    folder = build_report(tmp_path, "r1")
    report = load_report(folder)
    assert report["metadata"]["sdk_version"]
    assert report["metadata"]["strategy_hash"]
    assert report["metadata"]["data_fingerprint"]["bars"] == 30

    bars = synthetic_bars(5, inst="BTC-USDT")
    result = BacktestEngine(
        FakeData(bars, spot_instrument()),
        Strategy(),
        BacktestConfig("BTC-USDT", bars[0].ts, bars[-1].ts + timedelta(minutes=1)),
    ).run()
    extra = save_backtest(
        result,
        strategy_name="Hold",
        folder=tmp_path / "r2",
        metadata={"notebook": "demo.ipynb"},
    )
    assert load_report(extra)["metadata"]["extra"] == {"notebook": "demo.ipynb"}
