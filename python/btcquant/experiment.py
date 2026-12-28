"""完整引擎输入归档和离线重跑；旧报告仍可按原有方式读取。"""
from __future__ import annotations

import functools
import hashlib
import importlib.metadata
import json
import os
import platform
import shutil
import subprocess
import sys
from dataclasses import fields, is_dataclass
from datetime import datetime
from decimal import Decimal, getcontext, localcontext
from pathlib import Path
from uuid import uuid4

METHODS = ("bars", "execution_bars", "mark_bars", "instrument", "funding",
           "position_tiers", "funding_price", "funding_windows")


def _encode(value):
    from .data import BarSeries

    if isinstance(value, Decimal):
        return {"$decimal": str(value)}
    if isinstance(value, datetime):
        return {"$datetime": value.isoformat()}
    if isinstance(value, BarSeries):
        return {"$series": value.timeframe, "inst": value.inst,
                "bars": [_encode(b) for b in value]}
    if is_dataclass(value):
        return {"$type": type(value).__name__,
                "fields": {f.name: _encode(getattr(value, f.name)) for f in fields(value)}}
    if isinstance(value, tuple):
        return {"$tuple": [_encode(v) for v in value]}
    if isinstance(value, list):
        return [_encode(v) for v in value]
    if isinstance(value, dict):
        return {str(k): _encode(v) for k, v in value.items()}
    if value is None or isinstance(value, (str, int, float, bool)):
        return value
    raise TypeError(f"无法归档引擎输入类型：{type(value).__name__}")


def _decode(value):
    from .broker import Fees
    from .data import Bar, BarSeries, FundingRate, Instrument
    from .engine import BacktestConfig
    from .simulation import SimulationSettings

    if isinstance(value, list):
        return [_decode(v) for v in value]
    if not isinstance(value, dict):
        return value
    if "$decimal" in value:
        return Decimal(value["$decimal"])
    if "$datetime" in value:
        return datetime.fromisoformat(value["$datetime"])
    if "$tuple" in value:
        return tuple(_decode(v) for v in value["$tuple"])
    if "$series" in value:
        return BarSeries(value["inst"], value["$series"], [_decode(v) for v in value["bars"]])
    if "$type" in value:
        types = {c.__name__: c for c in
                 (Bar, FundingRate, Instrument, Fees, BacktestConfig, SimulationSettings)}
        if value["$type"] not in types:
            raise ValueError("不支持的归档输入类型")
        return types[value["$type"]](**{k: _decode(v) for k, v in value["fields"].items()})
    return {k: _decode(v) for k, v in value.items()}


def _json(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, allow_nan=False,
                      separators=(",", ":"))


def _key(name, args, kwargs):
    return _json([name, _encode(args), _encode(kwargs)])


class RecordingData:
    """只记录引擎实际调用，保留可选接口缺失的语义，不额外取数。"""

    def __init__(self, source):
        self.source = source
        self.records = {}
        self.available = [name for name in METHODS if hasattr(source, name)]
        context = getcontext()
        self.decimal = {k: getattr(context, k) for k in
                        ("prec", "rounding", "Emin", "Emax", "capitals", "clamp")}
        self.decimal["traps"] = {k.__name__: v for k, v in context.traps.items()}

    def __getattr__(self, name):
        target = getattr(self.source, name)
        if name not in METHODS:
            return target

        def call(*args, **kwargs):
            value = target(*args, **kwargs)
            if name in ("funding", "position_tiers"):
                value = list(value)
            key = _key(name, args, kwargs)
            encoded = _encode(value)
            # 同一查询出现变化时不能把它伪装成固定快照。
            if key in self.records and self.records[key] != encoded:
                raise ValueError("同一次回测的数据源对相同查询返回不同输入")
            self.records[key] = encoded
            return value

        return call

    def snapshot(self, config):
        return {"schema_version": 1, "config": _encode(config), "decimal": self.decimal,
                "available": self.available, "records": self.records,
                "requires_preflight": getattr(self.source, "requires_preflight", False)}


class FrozenData:
    def __init__(self, payload):
        self.payload = payload
        self.requires_preflight = payload.get("requires_preflight", False)

    def __getattr__(self, name):
        if name not in self.payload["available"]:
            raise AttributeError(name)

        def call(*args, **kwargs):
            key = _key(name, args, kwargs)
            if key not in self.payload["records"]:
                raise ValueError(f"离线输入未包含查询 {name}，不会回退到网络数据源")
            return _decode(self.payload["records"][key])

        return call


@functools.lru_cache(maxsize=1)
def _environment():
    return {"python": platform.python_version(), "implementation": platform.python_implementation(),
            "packages": dict(sorted((d.metadata["Name"].lower(), d.version)
                                    for d in importlib.metadata.distributions()
                                    if d.metadata["Name"]))}


def _signature(report):
    keys = ("metrics", "data", "equity", "fills", "rejections", "orders")
    return hashlib.sha256(_json({k: report[k] for k in keys}).encode()).hexdigest()


def _digest(path):
    from .strategy_archive import file_hash
    return file_hash(path)


def write_experiment(folder, payload, report):
    from . import __version__
    from .desktop_backtest import _write_json
    from .market_snapshot import write_market_snapshot

    folder = Path(folder)
    root = folder / "experiment"
    root.mkdir(exist_ok=True)
    inputs = root / "inputs.json.gz"
    write_market_snapshot(payload, inputs)
    hashes = {"experiment/inputs.json.gz": _digest(inputs)}
    # 固定 SDK 源码，避免仅记录版本号但同版本代码已被修改。
    package = Path(__file__).parent
    for source in sorted(package.rglob("*.py")):
        target = root / "sdk" / "btcquant" / source.relative_to(package)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
        hashes[target.relative_to(folder).as_posix()] = _digest(target)
    entry = None
    run = folder / "run.json"
    if run.is_file():
        relative = json.loads(run.read_text(encoding="utf-8-sig")).get("entry")
        workspace = (folder / "workspace").resolve()
        candidate = (workspace / (relative or "")).resolve()
        if relative and candidate.is_relative_to(workspace) and candidate.is_file():
            entry = candidate.relative_to(folder.resolve()).as_posix()
            for source in sorted(workspace.rglob("*")):
                if source.is_file() and "__pycache__" not in source.parts:
                    if source.is_symlink() or not source.resolve().is_relative_to(workspace):
                        raise ValueError("策略归档含目录外链接，不能作为离线重跑包")
                    hashes[source.relative_to(folder.resolve()).as_posix()] = _digest(source)
    manifest = {"schema_version": 1, "sdk_version": __version__, "entry": entry,
                "environment": _environment(), "files": hashes, "result_sha256": _signature(report)}
    target = folder / "experiment.json"
    _write_json(manifest, target)
    return {"schema_version": 1, "manifest": "experiment.json", "sha256": _digest(target)}


def load_experiment(folder, *, check_environment=True):
    import gzip

    folder = Path(folder).resolve()
    report = json.loads((folder / "report.json").read_text(encoding="utf-8-sig"))
    reference = report.get("experiment")
    if not reference:
        raise ValueError("旧报告没有完整输入归档，可继续查看，但不能保证离线重跑")

    def checked(relative, digest):
        path = (folder / relative).resolve()
        if not path.is_relative_to(folder) or not path.is_file() or _digest(path) != digest:
            raise ValueError(f"实验归档校验失败：{relative}")
        return path

    manifest = json.loads(checked(reference["manifest"], reference["sha256"]).read_text(encoding="utf-8"))
    if reference.get("schema_version") != 1 or manifest.get("schema_version") != 1:
        raise ValueError("不支持的实验归档版本")
    required = {"experiment/inputs.json.gz", "experiment/sdk/btcquant/__init__.py",
                "experiment/sdk/btcquant/engine.py", "experiment/sdk/btcquant/experiment.py"}
    if not required.issubset(manifest["files"]):
        raise ValueError("实验归档清单不完整")
    for relative, digest in manifest["files"].items():
        checked(relative, digest)
    if _signature(report) != manifest["result_sha256"]:
        raise ValueError("报告结果与实验归档不一致")
    if check_environment:
        current = _environment()
        expected = manifest["environment"]
        mismatches = []
        if (current["python"], current["implementation"]) != (expected["python"], expected["implementation"]):
            mismatches.append(f"Python {expected['python']}")
        for name, version in expected["packages"].items():
            if current["packages"].get(name) != version:
                mismatches.append(f"{name}=={version}")
        if mismatches:
            raise ValueError("离线重跑环境不匹配，请按 experiment.json 恢复依赖：" + ", ".join(mismatches[:12]))
    payload = json.loads(gzip.decompress((folder / "experiment/inputs.json.gz").read_bytes()))
    if payload.get("schema_version") != 1:
        raise ValueError("不支持的输入归档版本")
    return payload, manifest


def replay_backtest(folder, strategy):
    """使用归档输入重新运行显式策略对象；适用于 Notebook、类式或函数式包装策略。"""
    from .desktop_backtest import make_report
    from .engine import BacktestEngine

    payload, manifest = load_experiment(folder)
    package = Path(__file__).parent
    for relative, digest in manifest["files"].items():
        prefix = "experiment/sdk/btcquant/"
        if relative.startswith(prefix):
            path = package / relative[len(prefix):]
            if not path.is_file() or _digest(path) != digest:
                raise ValueError("当前 SDK 源码与归档不同，请使用 replay 命令运行归档 SDK")
    with localcontext() as context:
        import decimal
        for key, value in payload["decimal"].items():
            if key == "traps":
                for name, enabled in value.items():
                    context.traps[getattr(decimal, name)] = enabled
            else:
                setattr(context, key, value)
        config = _decode(payload["config"])
        if callable(strategy) and not hasattr(strategy, "on_bar"):
            from .simple import _FunctionStrategy
            from .strategy import validate_strategy_source

            validate_strategy_source(strategy)
            strategy = _FunctionStrategy(config.inst, strategy)
        result = BacktestEngine(FrozenData(payload), strategy, config).run()
    if _signature(make_report(result)) != manifest["result_sha256"]:
        raise ValueError("重跑的成交、权益、订单或统计与原结果不一致")
    return result


def replay_script(folder, output=None, *, timeout=600):
    """校验后在独立进程中执行归档入口；禁止网络，结果写入全新目录。"""
    folder = Path(folder).resolve()
    _, manifest = load_experiment(folder)
    if not manifest["entry"]:
        raise ValueError("归档没有完整脚本入口，请通过 replay_backtest(folder, strategy) 提供策略")
    output = Path(output).resolve() if output else folder.with_name(folder.name + "-replay-" + uuid4().hex[:8])
    if output.is_relative_to(folder):
        raise ValueError("重跑输出必须位于原始归档之外")
    output.mkdir(parents=True, exist_ok=False)
    sdk = folder / "experiment/sdk"
    bootstrap = "import sys;sys.path.insert(0,sys.argv[1]);from btcquant.experiment import _rerun_entry;_rerun_entry(sys.argv[2],sys.argv[3])"
    # 与桌面脚本一致，重定向到管道时也用 UTF-8 写中文报告和日志。
    env = {
        **os.environ,
        "PYTHONNOUSERSITE": "1",
        "PYTHONDONTWRITEBYTECODE": "1",
        "PYTHONUTF8": "1",
        "PYTHONIOENCODING": "utf-8",
        "BTCQUANT_REPORT_DIR": str(output),
        "BTCQUANT_API": "http://127.0.0.1:1",
    }
    try:
        result = subprocess.run([sys.executable, "-s", "-B", "-c", bootstrap, str(sdk), str(folder), str(output)],
                                cwd=output, env=env, capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired as exc:
        (output / "stdout.log").write_bytes(exc.stdout or b"")
        (output / "stderr.log").write_bytes(exc.stderr or b"")
        raise TimeoutError(f"离线重跑超时，进程已停止：{output}") from exc
    (output / "stdout.log").write_bytes(result.stdout)
    (output / "stderr.log").write_bytes(result.stderr)
    if result.returncode:
        raise ValueError(f"离线重跑失败，请查看 {output / 'stderr.log'}")
    return output


def _rerun_entry(folder, output):
    import runpy
    import socket

    import btcquant

    from . import desktop_backtest
    from .desktop_backtest import _write_json, make_report, write_report
    from .engine import BacktestEngine

    folder, output = Path(folder), Path(output)
    payload, manifest = load_experiment(folder)

    # 函数式 API 会在创建引擎前读取产品规则；同样必须使用冻结数据。
    from .data import DataClient
    from .http_data import HttpDataClient

    frozen = FrozenData(payload)
    frozen_config = _decode(payload["config"])
    # 仅在离线重跑的子进程里，供按相对时间取数的脚本复用原始区间。
    os.environ["BTCQUANT_REPLAY_END"] = frozen_config.end.isoformat()

    def no_connection(self, *args, **kwargs):
        self._conn = None  # DataClient 的 context manager 退出仍可正常 close。

    def data_method(name):
        def call(self, *args, **kwargs):
            return getattr(frozen, name)(*args, **kwargs)
        return call

    for client_type in (DataClient, HttpDataClient):
        client_type.__init__ = no_connection
        for name in METHODS:
            setattr(client_type, name, data_method(name))
        client_type.instruments = lambda self: [frozen.instrument(frozen_config.inst)]

    def offline(*args, **kwargs):
        raise RuntimeError("离线重跑禁止网络访问；全部引擎数据必须来自实验归档")

    socket.socket.connect = offline
    socket.socket.connect_ex = offline
    socket.socket.sendto = offline
    socket.create_connection = offline
    workspace = output / "workspace"
    shutil.copytree(folder / "workspace", workspace)
    entry = output / manifest["entry"]
    _write_json({"entry": entry.relative_to(workspace).as_posix(), "mode": "backtest"}, output / "run.json")
    captured = []
    original_run = BacktestEngine.run

    def run(engine):
        if captured:
            raise ValueError("完整脚本包含多次回测，请通过 replay_backtest 提供目标策略")
        if _encode(engine.config) != payload["config"]:
            raise ValueError("脚本生成的配置与归档不同，请通过 replay_backtest 使用冻结配置")
        # replay_backtest 调用同一原入口，避免递归进入本钩子。
        BacktestEngine.run = original_run
        try:
            result = replay_backtest(folder, engine.strategy)
        finally:
            BacktestEngine.run = run
        captured.append(result)
        return result

    def save(*args, **kwargs):
        return output

    BacktestEngine.run = run
    desktop_backtest.save_backtest = btcquant.save_backtest = save
    sys.path.insert(0, str(entry.parent))
    sys.argv = [str(entry)]
    os.chdir(workspace)
    try:
        runpy.run_path(str(entry), run_name="__main__")
    except SystemExit as exc:
        if exc.code not in (None, 0):
            raise
    if len(captured) != 1:
        raise ValueError("脚本没有执行目标回测")
    report = make_report(captured[0])
    actual = _signature(report)
    _write_json({"expected": manifest["result_sha256"], "actual": actual,
                 "matched": actual == manifest["result_sha256"]}, output / "replay-check.json")
    write_report(report, output, timings=captured[0].timings)
    if actual != manifest["result_sha256"]:
        raise ValueError("重跑的成交、权益、订单或统计与原结果不一致")
