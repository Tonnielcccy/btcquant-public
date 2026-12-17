"""桌面执行成功时自动保存；失败时不把部分回测冒充成功结果。"""
import json
import sys

import pytest

from btcquant.desktop_runner import run_script
from btcquant.engine import BacktestEngine

SCRIPT = '''
from datetime import timedelta
from conftest import synthetic_bars, FakeData, spot_instrument
from btcquant import BacktestConfig, BacktestEngine, Strategy, save_backtest

class Noop(Strategy):
    def on_bar(self, ctx, bar):
        pass

def main():
    bars = synthetic_bars(20, inst="BTC-USDT")
    cfg = BacktestConfig(bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1))
    result = BacktestEngine(FakeData(bars, spot_instrument()), Noop(), cfg).run()
    print("equity", result.final_equity)
    {ending}

if __name__ == "__main__":
    main()
'''


def prepare(tmp_path, monkeypatch, ending="pass"):
    entry = tmp_path / "my_strategy.py"
    folder = tmp_path / "report"
    entry.write_text(SCRIPT.format(ending=ending), encoding="utf-8")
    monkeypatch.setenv("BTCQUANT_REPORT_DIR", str(folder))
    return entry, folder


def test_auto_saves_a_result_local_to_main_and_restores_runtime(tmp_path, monkeypatch):
    entry, folder = prepare(tmp_path, monkeypatch)
    original_run, argv, paths = BacktestEngine.run, sys.argv, sys.path[:]
    run_script(entry, folder)
    report = json.loads((folder / "report.json").read_text(encoding="utf-8"))
    assert report["config"]["strategy"] == "my_strategy"
    assert report["metrics"]["total_return"] == 0
    assert report["metrics"]["final_equity"] == report["metrics"]["initial_cash"]
    assert len(report["equity"]) == 20
    assert BacktestEngine.run is original_run
    assert sys.argv is argv and sys.path == paths


def test_explicit_report_keeps_its_strategy_name(tmp_path, monkeypatch):
    entry, folder = prepare(tmp_path, monkeypatch, 'save_backtest(result, strategy_name="explicit")')
    run_script(entry, folder)
    report = json.loads((folder / "report.json").read_text(encoding="utf-8"))
    assert report["config"]["strategy"] == "explicit"


@pytest.mark.parametrize("ending", ['raise RuntimeError("late failure")', "raise SystemExit(2)"])
def test_failure_never_autosaves_a_partial_result(tmp_path, monkeypatch, ending):
    entry, folder = prepare(tmp_path, monkeypatch, ending)
    original = BacktestEngine.run
    with pytest.raises((RuntimeError, SystemExit)):
        run_script(entry, folder)
    assert not (folder / "report.json").exists()
    assert BacktestEngine.run is original


def test_successful_system_exit_still_saves(tmp_path, monkeypatch):
    entry, folder = prepare(tmp_path, monkeypatch, "raise SystemExit(0)")
    run_script(entry, folder)
    assert (folder / "report.json").exists()


def test_multiple_backtests_use_last_result_with_a_hint(tmp_path, monkeypatch):
    entry, folder = prepare(tmp_path, monkeypatch)
    source = entry.read_text(encoding="utf-8").replace(
        '    print("equity", result.final_equity)',
        '    bars = synthetic_bars(12, inst="BTC-USDT")\n'
        '    cfg = BacktestConfig(bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1))\n'
        '    BacktestEngine(FakeData(bars, spot_instrument()), Noop(), cfg).run()',
    )
    entry.write_text(source, encoding="utf-8")
    run_script(entry, folder)
    report = json.loads((folder / "report.json").read_text(encoding="utf-8"))
    assert len(report["equity"]) == 12
    assert any("最后一次" in warning for warning in report["warnings"])


def test_plain_script_does_not_invent_backtest_metrics(tmp_path):
    entry = tmp_path / "plain.py"
    entry.write_text('print("done")\n', encoding="utf-8")
    run_script(entry, tmp_path / "report")
    assert not (tmp_path / "report/report.json").exists()
