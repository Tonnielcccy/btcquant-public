"""完整回测脚本的模拟执行模式。参数仅取自原脚本调用。"""

from __future__ import annotations

import inspect
import json
import os
import runpy
import sys
import uuid
from collections.abc import Mapping
from dataclasses import asdict, fields, is_dataclass, replace
from datetime import timedelta
from decimal import Decimal
from pathlib import Path
from types import SimpleNamespace

from . import metrics
from .broker import Fees, OrderStatus
from .engine import BacktestResult
from .paper import PaperBroker
from .simulation import ACTIVE_SIMULATION


def variables(strategy):
    target = getattr(strategy, "_on_bar", strategy)
    values = (
        inspect.getclosurevars(target).nonlocals if inspect.isfunction(target) else vars(strategy)
    )

    def clean(value, depth=0):
        if value is None or isinstance(value, (str, int, float, bool)):
            return value
        if isinstance(value, Decimal):
            return str(value)
        if depth < 3 and isinstance(value, dict):
            return {str(k): clean(v, depth + 1) for k, v in list(value.items())[:100]}
        if depth < 3 and isinstance(value, (list, tuple)):
            return [clean(v, depth + 1) for v in value[:100]]
        return f"<{type(value).__name__}>"

    return {name: clean(value) for name, value in values.items() if not name.startswith("_")}


def strategy_parameters(strategy):
    """只提取声明的配置；保留 variables 作为兼容的初始状态诊断。"""
    target = getattr(strategy, "_on_bar", strategy)
    declared = getattr(strategy, "parameters", getattr(target, "parameters", None))
    if isinstance(declared, Mapping):
        return json.loads(json.dumps(dict(declared), default=str))
    module = sys.modules.get(getattr(target, "__module__", type(strategy).__module__))
    defaults = getattr(module, "PARAMETERS", {})
    supplied = getattr(strategy, "_btcq_parameters", {})
    if is_dataclass(strategy):
        supplied = {
            **{f.name: getattr(strategy, f.name) for f in fields(strategy) if f.init},
            **supplied,
        }
    values = {**(defaults if isinstance(defaults, Mapping) else {}), **supplied}
    # 任意参数名均可；复杂配置可显式声明 parameters，标签由 PARAMETER_LABELS 提供。
    return json.loads(
        json.dumps(
            {
                name: value
                for name, value in values.items()
                if not name.startswith("_") and not callable(value)
            },
            default=str,
        )
    )


def parameter_labels(strategy):
    target = getattr(strategy, "_on_bar", strategy)
    module = sys.modules.get(getattr(target, "__module__", type(strategy).__module__))
    labels = getattr(target, "PARAMETER_LABELS", getattr(module, "PARAMETER_LABELS", {}))
    result = {str(k): str(v) for k, v in labels.items()} if isinstance(labels, dict) else {}
    return {
        **result,
        **{k: str(v["label"]) for k, v in parameter_schema(strategy).items() if "label" in v},
    }


def parameter_schema(strategy):
    target = getattr(strategy, "_on_bar", strategy)
    module = sys.modules.get(getattr(target, "__module__", type(strategy).__module__))
    schema = dict(getattr(module, "PARAMETER_SCHEMA", {}))
    schema.update(getattr(target, "PARAMETER_SCHEMA", {}))
    for cls in reversed(type(strategy).__mro__):
        schema.update(cls.__dict__.get("PARAMETER_SCHEMA", {}))
    if is_dataclass(strategy):
        for f in fields(strategy):
            if f.init and f.metadata:
                schema[f.name] = dict(f.metadata)
    return {str(k): dict(v) for k, v in schema.items() if isinstance(v, Mapping)}


class ScriptSimulation:
    def __init__(self, entry, folder, run_id):
        self.entry, self.folder, self.run_id = entry, folder, run_id
        self.calls = 0
        self.executing = False
        self.last_result = None

    def run(self, strategy, config):
        if self.executing:
            raise ValueError("策略回调中不能嵌套启动另一个回测或模拟")
        if config.order_unit != "USDT":
            raise ValueError('模拟采用 USDT 金额下单，请在原脚本的回测配置中设置 order_unit="USDT"')
        opts = config.simulation
        fee = config.fees or Fees()
        if fee.min_fee:
            raise ValueError("当前盘口模型不支持 min_fee，请在脚本中设为 0")
        is_swap = config.inst.endswith("-SWAP")
        fee_bps = (fee.swap_taker if is_swap else fee.spot_taker) * 10000
        parameters = variables(strategy)
        broker = PaperBroker.create(
            config.inst,
            capital=config.initial_cash,
            fee_bps=fee_bps,
            latency_ms=opts.latency_ms,
            max_age_ms=opts.max_age_ms,
            leverage=config.leverage,
            include_funding=config.include_funding,
            allow_liquidation=config.allow_liquidation,
            use_position_tiers=config.use_position_tiers,
            maintenance_margin_ratio=config.maintenance_margin_ratio,
            strategy={
                "name": self.entry.name,
                "timeframe": config.timeframe,
                "event_mode": opts.event_mode,
                "parameters": strategy_parameters(strategy),
                "run_id": self.run_id,
            },
        )
        self.calls += 1
        if broker._snapshot.get("config", {}).get("execution") in ("okx_demo", "okx_live"):
            config = replace(config, initial_cash=broker.equity)
        try:
            result = self._run_session(strategy, config, broker, parameters)
            self.last_result = result
            return result
        finally:
            broker.stop()

    def _run_session(self, strategy, config, broker, parameters):
        opts = config.simulation
        from .paper_runner import run_strategy

        options = {
            "timeframe": config.timeframe,
            "warmup": opts.warmup,
            "event_mode": opts.event_mode,
            "parameters": parameters,
        }
        self.folder.mkdir(parents=True, exist_ok=True)
        manifest = {
            "mode": "paper",
            "run_id": self.run_id,
            "session": broker.session_id,
            "script": str(self.entry),
            "script_config": asdict(config),
            "simulation": asdict(opts),
            "strategy_variables": parameters,
            "strategy_parameters": strategy_parameters(strategy),
            "parameter_labels": parameter_labels(strategy),
            "parameter_schema": parameter_schema(strategy),
            "execution_model": broker._snapshot["config"]["execution"] if broker._snapshot.get("exchange") else "realtime_order_book",
            "account_callback_state": "latest_exchange_snapshot" if broker._snapshot.get("exchange") else "event_time",
            "historical_start_end_used": False,
        }
        (self.folder / "simulation-config.json").write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2, default=str), encoding="utf-8"
        )
        print(
            f"模拟模式：参数来自脚本 · {config.inst} · {config.timeframe} · 初始资金 {config.initial_cash} · 杠杆 {config.leverage}",
            flush=True,
        )
        print("OKX 模拟盘执行；余额、持仓、费用和成交以 OKX 为准；成交回调使用最近一次同步的账户状态。"
              if broker._snapshot.get("exchange") else
              "历史起止日期仅用于回测；当前从实时行情开始，滑点及参与率由盘口深度模型替代。", flush=True)
        self.executing = True
        try:
            outcome = run_strategy(
                self.entry,
                self.folder,
                broker=broker,
                options=options,
                duration=opts.duration,
                strategy_override=(strategy, {}),
            )
        finally:
            self.executing = False
        points = outcome["equity"]
        actual_end = max(points[-1].ts, points[0].ts + timedelta(microseconds=1))
        actual_config = replace(config, start=points[0].ts, end=actual_end)
        rejected = [
            order
            for order in outcome["orders"].values()
            if order.status == OrderStatus.REJECTED and not order.reject_reason.startswith("预热、")
        ]
        snapshot = outcome["snapshot"]
        result = BacktestResult(
            actual_config,
            points,
            outcome["fills"],
            rejected,
            outcome["gaps"],
            orders=list(outcome["orders"].values()),
            trade_events=outcome["trade_events"],
            liquidated=any(
                o["request"]["client_order_id"].startswith("liquidation-")
                for o in snapshot["orders"]
            ),
            data_summary={
                "mode": "paper",
                "session": broker.session_id,
                "run_id": self.run_id,
                "bars": outcome["summary"]["callbacks"],
                "first_ts": int(points[0].ts.timestamp()),
                "last_ts": int(points[-1].ts.timestamp()),
                "funding_records": len(snapshot.get("fundings", [])),
                "tier_records": int(config.inst.endswith("-SWAP") and config.use_position_tiers),
                "equity_interval_seconds": 1,
            },
        )
        result.strategy_path = str(self.entry)
        book = SimpleNamespace(
            fills=result.fills,
            rejected=rejected,
            fees_paid=Decimal(snapshot["fees"]),
            funding_paid=Decimal(snapshot.get("settled_funding", "0")),
            realized_pnl=Decimal(snapshot["realized"]),
            turnover=sum(
                (f.sz for f in result.fills),
                Decimal(0),
            ),
        )
        result.metrics = metrics.compute(
            points, book, config.initial_cash, 365 * 24 * 3600, coverage_end=actual_end
        )
        return result


def run_script(entry, folder):
    from .run_logging import execution_logging, trade_recording

    with trade_recording(folder), execution_logging(folder):
        _run_script(entry, folder)


def _run_script(entry, folder):
    entry, folder = Path(entry).resolve(), Path(folder).resolve()
    context = ScriptSimulation(
        entry, folder, os.environ.get("BTCQUANT_PAPER_RUN_ID") or uuid.uuid4().hex
    )
    token = ACTIVE_SIMULATION.set(context)
    argv, path = sys.argv, sys.path[:]
    sys.argv = [str(entry)]
    sys.path.insert(0, str(entry.parent))
    try:
        try:
            runpy.run_path(str(entry), run_name="__main__")
        except SystemExit as exit_:
            if exit_.code not in (None, 0):
                raise
        if context.calls == 0:
            raise ValueError(
                "脚本没有调用 backtest(...) 或 BacktestEngine.run()；请导入包含运行入口的完整回测脚本"
            )
        if context.last_result is not None and not (folder / "report.json").is_file():
            from .desktop_backtest import make_report, write_report

            result = context.last_result
            report = make_report(result, strategy_name=entry.stem)
            if context.calls > 1:
                report["warnings"].append("脚本包含多次模拟，自动摘要取最后一次；交易日志包含全部运行。")
            write_report(report, folder, timings=result.timings)
    finally:
        sys.argv, sys.path[:] = argv, path
        ACTIVE_SIMULATION.reset(token)


def simulate(strategy_file, *, output_dir=None):
    """模拟执行完整回测脚本；不接受品种、资金、周期等外部参数覆盖。"""
    entry = Path(strategy_file).resolve()
    if not entry.is_file():
        raise ValueError(f"找不到策略脚本：{entry}")
    from .paths import simulation_logs

    folder = Path(output_dir or simulation_logs() / f"script-{uuid.uuid4().hex}")
    run_script(entry, folder)
    return json.loads((folder / "strategy-state.json").read_text(encoding="utf-8"))


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: python -m btcquant.paper_script STRATEGY RUN_DIR")
    try:
        run_script(sys.argv[1], sys.argv[2])
    except Exception:
        raise SystemExit(1) from None
