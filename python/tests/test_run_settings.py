"""配置不混入运行状态；回测重开保留原始策略及依赖。"""

import hashlib
import json
from decimal import Decimal as D
from pathlib import Path

import pytest

from btcquant import Strategy
from btcquant.inspect_script import inspect_script
from btcquant.paper_script import parameter_labels, strategy_parameters
from btcquant.strategy_archive import restore_legacy_workspace


def test_constructor_parameters_use_effective_inherited_and_aliased_values():
    class Base(Strategy):
        def __init__(self, risk=".01", cap=".5"):
            self.max_risk = D(risk)
            self.pending = None

    class Custom(Base):
        def __init__(self, fast, slow, **options):
            super().__init__(**options)
            self.closes = []

    values = strategy_parameters(Custom(fast=3, slow=9, risk=".02"))
    assert values == {"fast": 3, "slow": 9, "risk": ".02", "cap": ".5"}


def test_explicit_configuration_and_chinese_labels_are_preserved():
    class Custom:
        parameters = {"weights": [D(".4"), D(".6")], "enabled": True}
        PARAMETER_LABELS = {"weights": "配置权重", "enabled": "允许交易"}

    assert strategy_parameters(Custom()) == {"weights": ["0.4", "0.6"], "enabled": True}
    assert parameter_labels(Custom())["weights"] == "配置权重"


def test_actual_script_preview_distinguishes_configuration_from_diagnostics():
    entry = Path(__file__).parents[1] / "strategies/ma_cross.py"
    settings = inspect_script(entry)
    assert settings["script_config"]["order_unit"] == "USDT"
    assert settings["strategy_parameters"]["fast"] == 5
    assert settings["strategy_parameters"]["slow"] == 20
    assert "closes" not in settings["strategy_parameters"]
    assert "closes" in settings["strategy_variables"]


def snapshot(root):
    source = root / "strategy_source"
    source.mkdir()
    files = {"entry.py": "import helper\n", "helper.py": "value = 42\n"}
    for name, content in files.items():
        (source / name).write_text(content, encoding="utf-8")
    hashes = {name: hashlib.sha256((source / name).read_bytes()).hexdigest() for name in files}
    (root / "strategy_source_sha256.json").write_text(json.dumps(hashes))
    report = root / "entry/report.json"
    report.parent.mkdir()
    report.write_text('{"original":"preserved"}')
    return source, report


def test_replay_keeps_report_and_restores_complete_bundle(tmp_path):
    _, report = snapshot(tmp_path)
    before = report.read_bytes()
    restore_legacy_workspace(tmp_path, "entry")
    assert json.loads((report.parent / "run.json").read_text())["entry"] == "entry.py"
    assert (report.parent / "workspace/helper.py").read_text() == "value = 42\n"
    assert report.read_bytes() == before


def test_corrupt_snapshot_cannot_create_a_workspace(tmp_path):
    source, report = snapshot(tmp_path)
    (source / "helper.py").write_text("corrupted")
    with pytest.raises(ValueError, match="校验"):
        restore_legacy_workspace(tmp_path, "entry")
    assert not (report.parent / "workspace").exists()


def test_user_edits_in_replay_are_never_overwritten(tmp_path):
    _, report = snapshot(tmp_path)
    restore_legacy_workspace(tmp_path, "entry")
    edited = report.parent / "workspace/helper.py"
    edited.write_text("user changes")
    with pytest.raises(FileExistsError):
        restore_legacy_workspace(tmp_path, "entry")
    assert edited.read_text() == "user changes"
