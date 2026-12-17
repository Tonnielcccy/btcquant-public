"""验证实际运行的交易留痕、异常恢复和精简后的输出契约。"""

import json
import logging
import os
import subprocess
import sys
from pathlib import Path

import pytest
from test_paper_runner import FakeBroker

from btcquant import Strategy
from btcquant.desktop_runner import run_script
from btcquant.paper_runner import run_strategy
from btcquant.paper_script import run_script as run_paper_script

SCRIPT = '''
from datetime import timedelta
from conftest import FakeData, synthetic_bars, spot_instrument
from btcquant import BacktestConfig, BacktestEngine, Strategy

class Trades(Strategy):
    def on_bar(self, ctx, bar):
        count = ctx.state.get('count', 0) + 1
        ctx.state['count'] = count
        if count == 1:
            ctx.submit('BTC-USDT', 'buy', '0.001', tag='entry')
        if count == 4:
            ctx.close_position('BTC-USDT')

    def on_fill(self, ctx, fill):
        {on_fill}

bars = synthetic_bars(12, inst='BTC-USDT')
data = FakeData(bars, spot_instrument())
{minute}
config = BacktestConfig(bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1))
BacktestEngine(data, Trades(), config).run()
'''


@pytest.mark.parametrize("minute", [False, True])
def test_history_without_strategy_logging_saves_signals_orders_fills_and_times(tmp_path, minute):
    entry, folder = tmp_path / "strategy.py", tmp_path / "run"
    entry.write_text(SCRIPT.format(on_fill="pass", minute=(
        "data.execution_bars = lambda *args: bars" if minute else ""
    )), encoding="utf-8")
    run_script(entry, folder)
    events = json.loads((folder / "trades.json").read_text(encoding="utf-8"))
    signals = [e for e in events if e["kind"] == "signal"]
    fills = [e for e in events if e["kind"] == "fill"]
    assert [s["action"] for s in signals] == ["open", "close"]
    assert len(fills) == 2 and all(e["ts"] for e in events)
    assert all(e["fill"]["fee"] and e["position"] for e in fills)
    assert fills[-1]["position"]["sz"] == "0"
    report = json.loads((folder / "report.json").read_text(encoding="utf-8"))
    assert len(report["orders"]) == len(report["fills"]) == 2
    assert all(o["created_ts"] for o in report["orders"])
    assert all(p.suffix in (".json", ".txt") or p.name == "market.json.gz"
               or (p.name == "experiment" and p.is_dir()) for p in folder.iterdir())
    from btcquant.experiment import load_experiment
    assert load_experiment(folder)[0]["records"]
    assert report["replay"]["snapshot"] == "market.json.gz"


def test_history_keeps_the_fill_before_a_callback_failure_and_records_traceback(tmp_path):
    entry, folder = tmp_path / "strategy.py", tmp_path / "run"
    entry.write_text(SCRIPT.format(on_fill='raise RuntimeError("fill callback failed")', minute=""),
                     encoding="utf-8")
    with pytest.raises(RuntimeError, match="fill callback failed"):
        run_script(entry, folder)
    events = json.loads((folder / "trades.json").read_text(encoding="utf-8"))
    assert len([e for e in events if e["kind"] == "fill"]) == 1
    text = (folder / "runtime.txt").read_text(encoding="utf-8")
    assert "Traceback" in text and "fill callback failed" in text
    assert "事件时间" in text and "BTC-USDT" in text and "o000001" in text
    assert not (folder / "report.json").exists()


def test_rejected_signal_has_a_timestamp_reason_and_runtime_entry(tmp_path):
    entry, folder = tmp_path / "invalid_order.py", tmp_path / "run"
    source = SCRIPT.format(on_fill="pass", minute="").replace(
        "'buy', '0.001'", "'buy', '-1'"
    )
    entry.write_text(source, encoding="utf-8")
    run_script(entry, folder)
    events = json.loads((folder / "trades.json").read_text(encoding="utf-8"))
    rejected = next(e for e in events if e["kind"] == "order"
                    and e["order"]["status"] == "rejected")
    reason = rejected["order"]["reject_reason"]
    assert rejected["ts"] and reason
    assert reason in (folder / "runtime.txt").read_text(encoding="utf-8")


def test_multiple_runs_keep_all_trades_and_separate_reused_order_ids(tmp_path):
    entry, folder = tmp_path / "twice.py", tmp_path / "run"
    source = SCRIPT.format(on_fill="pass", minute="")
    source += "\nBacktestEngine(data, Trades(), config).run()\n"
    entry.write_text(source, encoding="utf-8")
    run_script(entry, folder)
    events = json.loads((folder / "trades.json").read_text(encoding="utf-8"))
    for run in (1, 2):
        group = [e for e in events if e["run"] == run]
        assert len([e for e in group if e["kind"] == "fill"]) == 2
        assert len([e for e in group if e["kind"] == "signal"]) == 2


def test_paper_keeps_signals_and_the_fill_before_a_callback_failure(tmp_path):
    class Broken(Strategy):
        def on_quote(self, ctx, quote):
            if not ctx.state.get("entered"):
                ctx.submit("BTC-USDT", "buy", "1")
                ctx.state["entered"] = True

        def on_fill(self, ctx, fill):
            raise RuntimeError("paper fill callback failed")

    broker = FakeBroker()
    with pytest.raises(RuntimeError, match="paper fill callback failed"):
        run_strategy(tmp_path / "entry.py", tmp_path / "run", broker=broker,
                     options={"event_mode": "quote"}, strategy_override=(Broken(), {}))
    folder = tmp_path / "run"
    events = json.loads((folder / "trades.json").read_text(encoding="utf-8"))
    assert {e["kind"] for e in events} == {"signal", "order", "fill"}
    assert "paper fill callback failed" in (folder / "runtime.txt").read_text(encoding="utf-8")
    assert broker.stopped and not (folder / "events.jsonl").exists()


def test_complete_paper_script_automatically_saves_without_explicit_save(tmp_path, monkeypatch):
    entry, folder = tmp_path / "auto.py", tmp_path / "run"
    entry.write_text('''
from datetime import datetime, timezone
from btcquant import backtest, SimulationSettings
def strategy(ctx, quote):
    if not ctx.state.get('entered'):
        ctx.buy('1')
        ctx.state['entered'] = True
def on_fill(ctx, fill):
    if fill.side.value == 'buy': ctx.close()
backtest('BTC-USDT', datetime(2026,1,1,tzinfo=timezone.utc),
    datetime(2026,1,2,tzinfo=timezone.utc), strategy, order_unit='USDT',
    on_fill=on_fill, simulation=SimulationSettings(event_mode='quote', warmup=0))
''', encoding="utf-8")
    broker = FakeBroker()
    broker._snapshot.update(fees="0", realized="0")
    monkeypatch.setattr("btcquant.paper_script.PaperBroker.create", lambda *a, **kw: broker)
    run_paper_script(entry, folder)
    report = json.loads((folder / "report.json").read_text(encoding="utf-8"))
    assert len(report["fills"]) == 2 and report["data"]["mode"] == "paper"
    assert all(p.suffix in (".json", ".txt") for p in folder.iterdir())


def test_print_stderr_logging_and_nested_capture_share_one_txt(tmp_path):
    from btcquant.run_logging import execution_logging

    factory = logging.getLogRecordFactory()
    with execution_logging(tmp_path):
        print("plain output")
        print("error output", file=sys.stderr)
        logging.warning("logging warning")
        with execution_logging(tmp_path):
            print("nested output")
    text = (tmp_path / "runtime.txt").read_text(encoding="utf-8")
    for message in ("plain output", "error output", "logging warning", "nested output"):
        assert text.count(message) == 1
    assert "[INFO]" in text and "[ERROR]" in text
    assert logging.getLogRecordFactory() is factory


def test_named_logger_without_handlers_uses_the_fallback_once(tmp_path, monkeypatch):
    from btcquant.run_logging import execution_logging

    monkeypatch.setattr(logging.getLogger(), "handlers", [])
    logger = logging.getLogger("btcq.test.fallback")
    with execution_logging(tmp_path):
        logger.warning("named warning")
    text = (tmp_path / "runtime.txt").read_text(encoding="utf-8")
    assert text.count("named warning") == 1


def test_flushed_json_survives_process_exit_without_cleanup(tmp_path):
    source = '''
import os
from btcquant.run_logging import trade_recording, record
with trade_recording(os.environ['TEST_TRADE_FOLDER']):
    for i in range(250):
        record('signal', str(i), size='0.001')
    os._exit(7)
'''
    run = subprocess.run([sys.executable, "-c", source], timeout=15, env={
        **os.environ, "TEST_TRADE_FOLDER": str(tmp_path),
        "PYTHONPATH": str(Path(__file__).resolve().parents[1]),
    })
    assert run.returncode == 7
    events = json.loads((tmp_path / "trades.json").read_text(encoding="utf-8"))
    assert len(events) == 250 and events[-1]["ts"] == "249"


def test_reusing_a_log_folder_preserves_previous_transactions(tmp_path):
    from btcquant.run_logging import begin_run, record, trade_recording

    for i in range(2):
        with trade_recording(tmp_path):
            begin_run(str(i), "BTC-USDT")
            record("signal", str(i), size="1")
    events = json.loads((tmp_path / "trades.json").read_text(encoding="utf-8"))
    assert [e["ts"] for e in events] == ["0", "1"]
    assert [e["run"] for e in events] == [1, 2]
