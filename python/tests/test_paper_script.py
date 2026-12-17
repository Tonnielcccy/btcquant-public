import json
import runpy
import sys
from dataclasses import asdict
from decimal import Decimal

import pytest
from conftest import FakeData, swap_instrument, synthetic_bars
from test_paper_runner import FakeBroker

from btcquant import BacktestResult, SimulationSettings, simulate
from btcquant.paper_script import ScriptSimulation, run_script
from btcquant.simulation import ACTIVE_SIMULATION

SCRIPT = """
from datetime import datetime, timezone
from decimal import Decimal
from btcquant import backtest, Fees, SimulationSettings

def build_strategy(threshold, size):
    def strategy(ctx, bar):
        ctx.state['threshold'] = threshold
        if not ctx.state.get('entered'):
            ctx.buy(size)
            ctx.state['entered'] = True
    return strategy

if __name__ == '__main__':
    result = backtest('ETH-USDT-SWAP',
        start=datetime(2026, 1, 1, tzinfo=timezone.utc),
        end=datetime(2026, 1, 1, 2, tzinfo=timezone.utc),
        strategy=build_strategy(37, '0.02'), timeframe='15m', cash='23456',
        fees=Fees(swap_taker=Decimal('0.0007')), leverage='3',
        include_funding=False, allow_liquidation=False, use_position_tiers=False,
        maintenance_margin_ratio='0.008',
        simulation=SimulationSettings(warmup=37, latency_ms=23, max_age_ms=700))
"""


def test_same_complete_file_uses_exact_backtest_configuration_and_main_entry(tmp_path, monkeypatch):
    entry = tmp_path / "original.py"
    entry.write_text(SCRIPT, encoding="utf-8")
    data = FakeData(synthetic_bars(120, inst="ETH-USDT-SWAP"), swap_instrument("ETH-USDT-SWAP"))
    monkeypatch.setattr("btcquant.simple.HttpDataClient", lambda: data)
    historical = runpy.run_path(str(entry), run_name="__main__")["result"]
    assert isinstance(historical, BacktestResult) and historical.fills

    captured = []

    def capture(self, strategy, config):
        self.calls += 1
        captured.append((strategy, config))
        return historical

    monkeypatch.setattr(ScriptSimulation, "run", capture)
    # 模拟分派前不能读取历史数据，也不能重建策略并丢掉原闭包参数。
    monkeypatch.setattr(
        "btcquant.simple.HttpDataClient", lambda: pytest.fail("historical client used")
    )
    original_argv, original_path = sys.argv, sys.path[:]
    run_script(entry, tmp_path / "paper")
    assert asdict(captured[0][1]) == asdict(historical.config)
    from btcquant.paper_script import variables

    assert variables(captured[0][0]) == {"threshold": 37, "size": "0.02"}
    assert ACTIVE_SIMULATION.get() is None
    assert sys.argv is original_argv and sys.path == original_path


def test_engine_class_uses_original_constructed_strategy_and_configuration(tmp_path, monkeypatch):
    entry = tmp_path / "engine.py"
    entry.write_text(
        """
from datetime import datetime, timezone, timedelta
from btcquant import BacktestConfig, BacktestEngine, Strategy, SimulationSettings
class Original(Strategy):
    def __init__(self, period): self.period = period
    def on_bar(self, ctx, bar): pass
if __name__ == '__main__':
    start = datetime(2026, 1, 1, tzinfo=timezone.utc)
    config = BacktestConfig('BTC-USDT-SWAP', start, start+timedelta(days=1),
        initial_cash='67890', timeframe='4H', leverage='5',
        simulation=SimulationSettings(warmup=41))
    BacktestEngine(None, Original(41), config).run()
""",
        encoding="utf-8",
    )
    captured = []

    def capture(self, strategy, config):
        self.calls += 1
        captured.append((strategy, config))

    monkeypatch.setattr(ScriptSimulation, "run", capture)
    run_script(entry, tmp_path / "paper")
    strategy, config = captured[0]
    assert strategy.period == 41
    assert config.initial_cash == 67890 and config.leverage == 5
    assert config.timeframe == "4H" and config.simulation.warmup == 41


def test_complete_script_drives_orders_callbacks_and_returns_backtest_result(tmp_path, monkeypatch):
    entry = tmp_path / "auto.py"
    entry.write_text(
        """
from datetime import datetime, timezone
from btcquant import backtest, BacktestResult, SimulationSettings, save_backtest
def strategy(ctx, bar):
    if not ctx.state.get('entered'):
        ctx.buy('0.02')
        ctx.state['entered'] = True
def on_fill(ctx, fill):
    if fill.side.value == 'buy': ctx.close()
if __name__ == '__main__':
    result = backtest('ETH-USDT-SWAP', datetime(2026,1,1,tzinfo=timezone.utc),
        datetime(2026,1,2,tzinfo=timezone.utc), strategy,
        cash='23456', leverage='3', on_fill=on_fill, order_unit='USDT',
        include_funding=False, use_position_tiers=False,
        simulation=SimulationSettings(event_mode='quote', warmup=0))
    assert isinstance(result, BacktestResult)
    assert len(result.fills) == 2 and result.equity[-1].position == 0
    assert result.data_summary['mode'] == 'paper'
    save_backtest(result)
""",
        encoding="utf-8",
    )
    broker = FakeBroker()
    broker._snapshot.update(fees="0", realized="0")
    created = []

    def create(inst, **kwargs):
        created.append((inst, kwargs))
        broker._snapshot["config"].update(inst=inst, capital=str(kwargs["capital"]))
        broker._snapshot.update(cash=str(kwargs["capital"]), equity=str(kwargs["capital"]))
        return broker

    monkeypatch.setattr("btcquant.paper_script.PaperBroker.create", create)
    monkeypatch.setenv("BTCQUANT_REPORT_DIR", str(tmp_path / "run"))
    report = simulate(entry, output_dir=tmp_path / "run")
    assert created[0][0] == "ETH-USDT-SWAP"
    assert created[0][1]["capital"] == Decimal("23456")
    assert created[0][1]["leverage"] == 3
    assert created[0][1]["include_funding"] is False
    assert [r[0] for r in broker.requests] == ["buy", "sell"] and broker.stopped
    assert report["signals"] == 2 and report["fills"] == 2
    manifest = json.loads((tmp_path / "run/simulation-config.json").read_text(encoding="utf-8"))
    assert manifest["script_config"]["initial_cash"] == "23456"
    assert manifest["historical_start_end_used"] is False
    saved = json.loads((tmp_path / "run/report.json").read_text(encoding="utf-8"))
    assert any("实时模拟结果" in warning for warning in saved["warnings"])
    assert not any("历史标记价格" in warning for warning in saved["warnings"])
    assert saved["data"]["equity_interval_seconds"] == 1
    from copy import deepcopy

    from btcquant.result_analysis import analyze

    other_period = deepcopy(saved)
    other_period["config"]["timeframe"] = "4H"
    assert analyze(other_period)["metrics"] == analyze(saved)["metrics"]


def test_missing_entry_and_script_errors_restore_mode_and_do_not_fall_back(tmp_path):
    entry = tmp_path / "definitions_only.py"
    entry.write_text("def strategy(ctx, bar): pass", encoding="utf-8")
    with pytest.raises(ValueError, match="完整回测脚本"):
        run_script(entry, tmp_path / "run")
    assert ACTIVE_SIMULATION.get() is None
    entry.write_text('raise RuntimeError("original script error")', encoding="utf-8")
    with pytest.raises(RuntimeError, match="original script error"):
        run_script(entry, tmp_path / "run")
    assert ACTIVE_SIMULATION.get() is None
    with pytest.raises(TypeError, match="inst"):
        simulate(entry, inst="BTC-USDT")


@pytest.mark.parametrize(
    "options",
    [
        dict(warmup=-1),
        dict(max_age_ms=3000),
        dict(latency_ms=1001),
        dict(duration=0),
        dict(event_mode="other"),
    ],
)
def test_script_simulation_settings_reject_invalid_execution_limits(options):
    with pytest.raises(ValueError):
        SimulationSettings(**options)
