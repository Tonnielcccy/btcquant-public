"""不使用任何内置策略名或指标名验证通用配置与重开协议。"""

import importlib.util
import json
import sys
from dataclasses import dataclass, field

import pytest

from btcquant import Strategy
from btcquant.inspect_script import inspect_script
from btcquant.paper_script import parameter_schema, strategy_parameters
from btcquant.strategy_archive import archive_strategy


def test_arbitrary_constructor_names_defaults_kwargs_and_mutable_state():
    class Parent(Strategy):
        def __init__(self, glow_window=7, **options):
            self.cache = []
            self.changed_name = glow_window

    class Child(Parent):
        def __init__(self, theta=0.3, **options):
            super().__init__(**options)
            self.theta = 999  # 参数不能因运行状态同名而被错误改写

    obj = Child(theta=0.8, glow_window=19, arbitrary_choice="a")
    assert strategy_parameters(obj) == {"glow_window": 19, "theta": 0.8, "arbitrary_choice": "a"}


def test_dataclass_initial_fields_and_labels_are_configuration():
    @dataclass
    class Custom(Strategy):
        smoothing: float = field(default=0.3, metadata={"label": "平滑系数"})
        counter: int = field(default=0, init=False)

    assert strategy_parameters(Custom()) == {"smoothing": 0.3}
    assert parameter_schema(Custom())["smoothing"]["label"] == "平滑系数"


def test_mutable_input_is_frozen_before_constructor_or_runtime_updates():
    class Custom(Strategy):
        def __init__(self, allocation):
            self.buffer = allocation
            self.buffer.append(3)

    supplied = [1, 2]
    obj = Custom(supplied)
    supplied.append(4)
    assert strategy_parameters(obj) == {"allocation": [1, 2]}


def test_preview_isolates_two_unrelated_helpers_with_the_same_module_name(tmp_path):
    template = """from datetime import datetime, timezone
from helper import VALUE
from btcquant import BacktestConfig, BacktestEngine, Strategy
class Arbitrary(Strategy):
    def __init__(self, lookback=VALUE):
        self.buffer=[]
if __name__ == '__main__':
    c=BacktestConfig('BTC-USDT-SWAP',datetime(2026,1,1,tzinfo=timezone.utc),datetime(2026,1,2,tzinfo=timezone.utc))
    BacktestEngine(object(),Arbitrary(),c).run()
"""
    for value in (13, 29):
        folder = tmp_path / str(value)
        folder.mkdir()
        (folder / "helper.py").write_text(f"VALUE={value}\n")
        entry = folder / "entry.py"
        entry.write_text(template)
        assert inspect_script(entry)["strategy_parameters"] == {"lookback": value}


def test_missing_preview_entry_leaves_the_broker_and_runtime_unchanged(tmp_path):
    from btcquant.paper import PaperBroker
    from btcquant.simulation import ACTIVE_SIMULATION

    original = PaperBroker.__dict__["create"]
    runtime = ACTIVE_SIMULATION.get()
    with pytest.raises(ValueError, match="入口"):
        inspect_script(tmp_path / "missing" / "entry.py")
    assert PaperBroker.__dict__["create"] is original
    assert ACTIVE_SIMULATION.get() is runtime


@pytest.mark.parametrize("entry", ["alpha.py", "different_name.py"])
def test_archive_is_independent_of_strategy_names_and_preserves_packages(tmp_path, entry):
    source = tmp_path / "source"
    (source / "package").mkdir(parents=True)
    (source / entry).write_text("import package.helper\n")
    (source / "package/__init__.py").write_text("")
    (source / "package/helper.py").write_text("VALUE=42\n")
    (source / "config.json").write_text('{"window":13}')
    target = tmp_path / "result"
    archived = archive_strategy(target, source / entry, source)
    assert archived["entry"] == entry and "package/helper.py" in archived["files"]
    assert (target / "workspace/config.json").is_file()
    assert json.loads((target / "run.json").read_text())["entry"] == entry


def test_archive_rejects_escaping_entry_and_existing_user_edits(tmp_path):
    source = tmp_path / "source"
    source.mkdir()
    (source / "main.py").write_text("print(1)")
    outside = tmp_path / "outside.py"
    outside.write_text("print(2)")
    with pytest.raises(ValueError):
        archive_strategy(tmp_path / "result", outside, source)
    target = tmp_path / "result"
    archive_strategy(target, source / "main.py", source)
    (target / "workspace/main.py").write_text("user edits")
    with pytest.raises(FileExistsError):
        archive_strategy(target, source / "main.py", source)


def test_standard_save_backtest_discovers_unrelated_entry_and_local_dependency(
    tmp_path, monkeypatch
):
    from datetime import timedelta

    from conftest import spot_instrument, synthetic_bars

    from btcquant import BacktestConfig, BacktestEngine, MemoryData, save_backtest

    source = tmp_path / "source"
    source.mkdir()
    (source / "helper.py").write_text("WINDOW=17\n")
    entry = source / "unrelated_user_entry.py"
    entry.write_text("""from datetime import datetime,timezone
from helper import WINDOW
from btcquant import Strategy,BacktestEngine,BacktestConfig,HttpDataClient
class Universal(Strategy):
    def __init__(self, arbitrary_window=WINDOW):
        self.buffer=[]
    def on_bar(self,ctx,bar):
        pass
if __name__ == '__main__':
    c=BacktestConfig('BTC-USDT',datetime(2026,1,1,tzinfo=timezone.utc),datetime(2026,1,2,tzinfo=timezone.utc))
    BacktestEngine(HttpDataClient(),Universal(),c).run()
""")
    monkeypatch.syspath_prepend(str(source))
    spec = importlib.util.spec_from_file_location("unrelated_user_entry", entry)
    module = importlib.util.module_from_spec(spec)
    monkeypatch.setitem(sys.modules, "unrelated_user_entry", module)
    spec.loader.exec_module(module)
    bars = synthetic_bars(10, inst="BTC-USDT")
    result = BacktestEngine(
        MemoryData(bars, spot_instrument()),
        module.Universal(),
        BacktestConfig(bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1)),
    ).run()
    folder = save_backtest(result, folder=tmp_path / "report")
    assert (folder / "workspace/helper.py").is_file()
    assert json.loads((folder / "run.json").read_text())["entry"] == entry.name
    assert (
        inspect_script(folder / "workspace" / entry.name)["strategy_parameters"]["arbitrary_window"]
        == 17
    )
