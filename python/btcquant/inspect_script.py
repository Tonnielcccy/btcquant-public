"""捕获原脚本的实际回测配置，不建立模拟账户或运行交易。"""

import hashlib
import json
import runpy
import sys
from dataclasses import asdict
from pathlib import Path

from .paper import PaperBroker
from .paper_script import parameter_labels, parameter_schema, strategy_parameters, variables
from .simulation import ACTIVE_SIMULATION


class Captured(BaseException):
    pass


class Inspector:
    result = None

    def run(self, strategy, config):
        self.result = {
            "script_config": asdict(config),
            "simulation": asdict(config.simulation),
            "strategy_variables": variables(strategy),
            "strategy_parameters": strategy_parameters(strategy),
            "parameter_labels": parameter_labels(strategy),
            "parameter_schema": parameter_schema(strategy),
        }
        raise Captured()


def inspect_script(entry):
    entry = Path(entry).resolve()
    if not entry.is_file() or entry.suffix.lower() != ".py":
        raise ValueError("策略入口必须是存在的 Python 文件")
    names = {p.stem for p in entry.parent.glob("*.py")} | {
        p.name for p in entry.parent.iterdir() if p.is_dir() and (p / "__init__.py").is_file()
    }
    names -= {"btcquant", *sys.stdlib_module_names}
    runtime = Inspector()
    original_create = PaperBroker.__dict__["create"]

    def refuse_account(cls, *args, **kwargs):
        raise ValueError("读取运行设置时禁止创建模拟账户，请使用完整回测入口")

    PaperBroker.create = classmethod(refuse_account)
    token = ACTIVE_SIMULATION.set(runtime)
    argv, path = sys.argv, sys.path[:]
    removed = {k: sys.modules.pop(k) for k in list(sys.modules) if k.split(".")[0] in names}
    sys.argv = [str(entry)]
    sys.path.insert(0, str(entry.parent))
    try:
        try:
            runpy.run_path(str(entry), run_name="__main__")
        except Captured:
            pass
        if runtime.result is None:
            raise ValueError("完整脚本需要调用 backtest(...) 或 BacktestEngine.run()")
        return runtime.result
    finally:
        sys.argv, sys.path[:] = argv, path
        ACTIVE_SIMULATION.reset(token)
        PaperBroker.create = original_create
        for name in list(sys.modules):
            if name.split(".")[0] in names:
                sys.modules.pop(name, None)
        sys.modules.update(removed)


def upgrade_run_settings(folder, schema_entry=None):
    """从旧记录的完整工作区重读参数，配置不一致时拒绝覆盖原始记录。"""
    folder = Path(folder).resolve()
    original = json.loads((folder / "simulation-config.json").read_text(encoding="utf-8"))
    run = json.loads((folder / "run.json").read_text(encoding="utf-8-sig"))
    workspace = folder / "workspace"
    entry = (workspace / run["entry"]).resolve()
    if not entry.is_relative_to(workspace.resolve()) or not entry.is_file():
        raise ValueError("旧记录没有完整且有效的策略工作区")
    preview = inspect_script(entry)
    config = json.loads(json.dumps(preview["script_config"], default=str))
    if config != original["script_config"]:
        raise ValueError("当前源码配置与该次运行不一致，保留旧记录")
    if schema_entry is not None:
        schema = inspect_script(schema_entry)
        if schema["strategy_parameters"] != preview["strategy_parameters"]:
            raise ValueError("参数定义与旧记录的实参不一致，不能用于更新显示元数据")
    else:
        schema = preview
    settings = {
        "script_config": config,
        "strategy_parameters": preview["strategy_parameters"],
        "parameter_labels": schema["parameter_labels"],
        "parameter_schema": schema["parameter_schema"],
        "entry_sha256": hashlib.sha256(entry.read_bytes()).hexdigest(),
    }
    target = folder / "parameter-settings.json"
    temporary = target.with_suffix(".tmp")
    temporary.write_text(json.dumps(settings, ensure_ascii=False, indent=2), encoding="utf-8")
    temporary.replace(target)
    return settings


if __name__ == "__main__":
    value = inspect_script(sys.argv[1])
    Path(sys.argv[2]).write_text(
        json.dumps(value, ensure_ascii=False, indent=2, default=str), encoding="utf-8"
    )
