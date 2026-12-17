"""桌面回测任务协议与完整报告导出，和 UI 之间只传 JSON 文件。"""

from __future__ import annotations

import hashlib
import json
import os
import platform
import tempfile
from dataclasses import asdict
from datetime import datetime, timezone
from decimal import Decimal, InvalidOperation
from pathlib import Path
from time import perf_counter
from uuid import uuid4

from .broker import Fees
from .data import TIMEFRAME_MINUTES, BarSeries
from .engine import BacktestConfig, BacktestEngine
from .http_data import HttpDataClient

UTC = timezone.utc


def parse_time(value: str) -> datetime:
    """无时区日期在表单里明确按 UTC 解释。"""
    if not isinstance(value, str):
        raise ValueError("时间必须是 ISO 字符串")
    dt = datetime.fromisoformat(value.replace("Z", "+00:00"))
    return (dt if dt.tzinfo else dt.replace(tzinfo=UTC)).astimezone(UTC)


def validate_request(raw: dict) -> dict:
    req = dict(raw)
    if req.get("inst") not in ("BTC-USDT", "BTC-USDT-SWAP"):
        raise ValueError("请选择 BTC 现货或 USDT 永续")
    if req.get("timeframe") not in TIMEFRAME_MINUTES:
        raise ValueError("不支持的周期")
    try:
        start, end = parse_time(req["start"]), parse_time(req["end"])
    except (KeyError, TypeError, ValueError, AttributeError) as exc:
        raise ValueError("起止时间请使用 ISO 日期，如 2026-11-01 或 2026-11-01T00:00:00Z") from exc
    if start >= end:
        raise ValueError("开始时间必须早于结束时间；结束时间不包含在区间内")
    req["start"], req["end"] = start.isoformat(), end.isoformat()
    for key in ("fast", "slow"):
        value = str(req.get(key, ""))
        if not value.isascii() or not value.isdigit():
            raise ValueError("快慢均线必须是正整数")
        req[key] = int(value)
    if not 1 <= req["fast"] < req["slow"] <= 10000:
        raise ValueError("均线参数需要满足 1 ≤ 快线 < 慢线 ≤ 10000")
    for key in ("cash", "size", "leverage", "slippage_bps", "maker", "taker", "stop", "take", "participation"):
        try:
            value = Decimal(str(req[key]))
        except (KeyError, InvalidOperation) as exc:
            raise ValueError(f"{key} 必须是有效数字") from exc
        if not value.is_finite() or value < 0:
            raise ValueError(f"{key} 需要有限的非负数字")
        if key in ("cash", "size", "stop", "take", "participation") and value == 0:
            raise ValueError(f"{key} 必须大于 0")
        if key in ("maker", "taker", "stop", "take") and value >= 1:
            raise ValueError(f"{key} 是比例，需要小于 1")
        if key == "participation" and value > 1:
            raise ValueError("成交量参与率不能超过 1")
        if key == "leverage" and value < 1:
            raise ValueError("杠杆必须至少为 1")
        req[key] = str(value)
    if req["inst"] == "BTC-USDT" and Decimal(req["leverage"]) != 1:
        raise ValueError("现货回测只支持 1 倍杠杆")
    return req


class _Snapshot:
    """每次任务只下载一次，运行和报告共用相同的内存快照。"""

    def __init__(self, bars, inst, fundings, tiers):
        self.series, self.inst, self.fundings, self.tiers = bars, inst, fundings, tiers

    def bars(self, *args):
        return self.series

    def instrument(self, *args):
        return self.inst

    def funding(self, *args):
        return self.fundings

    def position_tiers(self, *args):
        return self.tiers


def run_request(raw: dict, data: HttpDataClient | None = None) -> dict:
    from strategies.ma_cross import MaCrossStrategy

    req = validate_request(raw)
    data = data or HttpDataClient()
    start, end = parse_time(req["start"]), parse_time(req["end"])
    inst = data.instrument(req["inst"])
    size, leverage = Decimal(req["size"]), Decimal(req["leverage"])
    if size < inst.min_sz or size % inst.lot_sz:
        raise ValueError(f"下单数量需要 ≥ {inst.min_sz}，且为 {inst.lot_sz} 的整数倍")
    if inst.max_lever is not None and leverage > inst.max_lever:
        raise ValueError(f"杠杆超过产品上限 {inst.max_lever}")
    raw_bars = data.bars(req["inst"], start, end, req["timeframe"])
    bars = BarSeries(raw_bars.inst, raw_bars.timeframe, (b for b in raw_bars if b.is_closed))
    if len(bars) < req["slow"] + 2:
        raise ValueError(f"完整收盘 K 线只有 {len(bars)} 根，至少需要慢线周期 + 2 = {req['slow'] + 2} 根")
    fundings = data.funding(req["inst"], start, end) if inst.is_swap else []
    tiers = data.position_tiers(req["inst"]) if inst.is_swap else []
    fees = Fees(**{
        f"{kind}_{liquidity}": Decimal(req[liquidity])
        for kind in ("spot", "swap") for liquidity in ("maker", "taker")
    })
    cfg = BacktestConfig(
        inst=req["inst"], start=start, end=end, initial_cash=Decimal(req["cash"]),
        timeframe=req["timeframe"], fees=fees, leverage=leverage,
        slippage_bps=Decimal(req["slippage_bps"]), participation_cap=Decimal(req["participation"]),
    )
    strategy = MaCrossStrategy(
        fast=req["fast"], slow=req["slow"], size=req["size"], inst=req["inst"],
        stop_pct=req["stop"], take_pct=req["take"], tick_size=str(inst.tick_sz),
    )
    result = BacktestEngine(_Snapshot(raw_bars, inst, fundings, tiers), strategy, cfg).run()
    report = make_report(result, strategy_name="MaCrossStrategy", config=req)
    report["warnings"].append("示例双均线策略只做多；期末持仓按市值计入净值，未强制平仓。")
    return report


def _json_value(value):
    if isinstance(value, Decimal):
        return str(value)
    if isinstance(value, datetime):
        return value.isoformat()
    if isinstance(value, dict):
        return {k: _json_value(v) for k, v in value.items()}
    if isinstance(value, (tuple, list)):
        return [_json_value(v) for v in value]
    return value


def _report_metadata(
    result, *, strategy_source=None, parameters=None, extra=None
) -> dict:
    """报告的可复现元数据。

    刻意**不写入墙钟时间**：同一运行环境下，同一份数据、同一组参数、同一份策略源码
    重复运行，`report.json` 应逐字节一致（桌面任务测试也依赖这一点）。文件系统时间
    已经能回答"什么时候生成的"。
    """
    from . import __version__

    source = strategy_source
    if source is None:
        source = getattr(result, "strategy_source", None)
    summary = result.data_summary
    cfg = result.config
    encoded = source.encode("utf-8") if isinstance(source, str) else None
    parameters_json = json.dumps(
        _json_value(parameters or {}), sort_keys=True, ensure_ascii=False
    )
    meta = {
        "sdk_version": __version__,
        "python_version": platform.python_version(),
        "platform": platform.platform(),
        "strategy_hash": hashlib.sha256(encoded).hexdigest() if encoded else None,
        "strategy_source_bytes": len(encoded) if encoded else 0,
        "parameters_hash": hashlib.sha256(parameters_json.encode("utf-8")).hexdigest(),
        "data_fingerprint": {
            "inst": cfg.inst,
            "timeframe": cfg.timeframe,
            "bars": summary.get("bars", 0),
            "first_ts": summary.get("first_ts"),
            "last_ts": summary.get("last_ts"),
            "skipped": summary.get("skipped", 0),
            "gaps": len(result.gaps),
            "missing_bars": sum(int(gap[2]) for gap in result.gaps),
            "funding_records": summary.get("funding_records", 0),
            "tier_records": summary.get("tier_records", 0),
            "execution_timeframe": summary.get("execution_timeframe",cfg.timeframe),
            "equity_timeframe": summary.get("equity_timeframe",cfg.timeframe),
            "mark_price_source": summary.get("mark_price_source","trade_proxy"),
            "trade_sha256": summary.get("trade_sha256"),
            "mark_sha256": summary.get("mark_sha256"),
        },
    }
    if extra:
        meta["extra"] = _json_value(extra)
    return meta


class _ReportDocument(dict):
    """A JSON dictionary with a transient reference to the engine's actual candles."""


def make_report(result, *, strategy_name="自定义策略", parameters=None, config=None,
                strategy_source=None, metadata=None) -> dict:
    """任意 Strategy 的回测结果转为桌面可读报告，不限制策略参数。"""
    started = perf_counter()
    cfg = result.config
    summary = result.data_summary
    config = dict(config) if config is not None else _json_value(asdict(cfg))
    config["strategy"] = strategy_name
    config["parameters"] = _json_value(parameters or {})
    warnings = []
    skipped = summary.get("skipped", 0)
    if skipped:
        warnings.append(f"已排除 {skipped} 根未收盘或基础分钟不完整的 K 线。")
    from .timeframes import shift_open

    last_open = datetime.fromtimestamp(summary["last_ts"], UTC)
    coverage_end = (datetime.fromtimestamp(summary["coverage_end"], UTC)
                    if "coverage_end" in summary else shift_open(last_open, cfg.timeframe))
    if (datetime.fromtimestamp(summary["first_ts"], UTC) > cfg.start
            or coverage_end < cfg.end):
        warnings.append("实际数据未覆盖请求区间的全部边界，请核对实际起止时间。")
    if result.gaps:
        warnings.append(f"有效 K 线有 {len(result.gaps)} 处缺口，共缺 {sum(g[2] for g in result.gaps)} 根；未填充虚假数据。")
    if summary.get("mode") == "paper":
        warnings.append("实时模拟结果：使用真实盘口和标记价格；固定回测滑点与成交量参与率由盘口深度模型替代。")
        if cfg.include_funding and cfg.inst.endswith("-SWAP"):
            warnings.append("资金费按实际费率结算；短时运行可能未跨越结算时点。")
        if not cfg.include_funding and cfg.inst.endswith("-SWAP"):
            warnings.append("本次脚本配置关闭了资金费率结算。")
    elif cfg.inst.endswith("-SWAP"):
        if summary.get("mark_price_source") != "historical_mark":
            warnings.append("缺少独立历史标记价格，本次资金费、权益及强平使用成交 K 线代理价格。")
        warnings.append("保证金阶梯与产品精度采用服务当前快照，未按历史版本还原。")
        if summary.get("funding_price_approximations", 0):
            warnings.append(f"有 {summary['funding_price_approximations']} 次持仓资金费缺少结算时刻的分钟价格，采用当时最后已知价格近似。")
        if not summary["funding_records"]:
            warnings.append("请求区间没有资金费率记录，本次资金费成本为零，请核查服务数据覆盖。")
        if not summary["tier_records"]:
            warnings.append(f"未使用保证金阶梯，强平检查采用配置维持保证金率 {cfg.maintenance_margin_ratio}。")
        if not cfg.include_funding:
            warnings.append("本次配置关闭了资金费率结算。")
    if result.metrics.get("short_sample"):
        warnings.append("样本不足 7 天，年化统计仅供参考。")
    if result.liquidated:
        warnings.append("本次回测触发强平，已提前终止。")
    if summary.get("execution_timeframe") == "1m":
        warnings.append("按 1m 行情撮合；分钟内采用开盘→持仓不利极值→有利极值→收盘路径，成交价与标记价按分段进度对齐，不能还原真实逐笔先后。")
        if summary.get("intrabar_ambiguities"):
            warnings.append(f"有 {summary['intrabar_ambiguities']} 个分钟同时覆盖止损、止盈，按不利方向优先处理。")
    elif summary.get("mode") != "paper":
        warnings.append("快照未提供分钟回放数据，使用策略周期 OHLC 撮合；盘中先后存在近似。")
    warnings.append("期末持仓按市值计入净值，未强制平仓。")
    peak = cfg.initial_cash
    equity = []
    for p in result.equity:
        peak = max(peak, p.equity)
        point = {
            "ts": int(p.ts.timestamp()), "equity": str(p.equity), "cash": str(p.cash),
            "position": str(p.position), "drawdown": float((peak - p.equity) / peak) if peak else 0.0,
        }
        if p.price is not None:
            point['price'] = str(p.price)
        equity.append(point)
    fills = [{
        "ts": int(f.ts.timestamp()), "timestamp_ms": int(f.ts.timestamp() * 1000),
        "inst": f.inst, "coid": f.coid,
        "side": f.side.value, "size": str(f.sz), "price": str(f.px), "fee": str(f.fee),
        "realized_pnl": str(f.realized_pnl), "liquidity": f.liquidity, "tag": f.tag,
        "unit": f.unit, "notional": str(f.notional),
        "contract_size": str(f.contract_size) if f.unit == "native" else None,
        "phase": f.phase,
    } for f in result.fills]
    from .run_logging import json_value

    rejections = [{"coid": o.coid, "reason": o.reject_reason,
                   "ts": json_value(o.created_ts), "inst": o.inst, "side": o.side.value,
                   "size": str(o.sz), "type": o.type.value} for o in result.rejected]
    report = _ReportDocument({
        "schema_version": 1, "config": config, "metrics": result.metrics, "data": summary,
        "warnings": warnings, "equity": equity, "fills": fills, "rejections": rejections,
        "orders": json_value(result.orders),
        "metadata": _report_metadata(
            result, strategy_source=strategy_source, parameters=parameters, extra=metadata
        ),
    })
    report.replay_bars = getattr(result, "replay_bars", None)
    report.input_snapshot = getattr(result, "input_snapshot", None)
    from .result_analysis import analyze

    report['analysis'] = analyze(report)
    result.timings['analysis_ms'] = (perf_counter() - started) * 1000
    return report


def save_backtest(result, *, strategy_name="自定义策略", parameters=None, folder=None,
                  strategy_source=None, metadata=None, strategy_entry=None, strategy_root=None) -> Path:
    """Notebook / Python 代码保存结果；回测中心刷新后可查看。

    BTCQUANT_REPORTS 由桌面设置；独立使用 SDK 时可显式指定 folder。
    不会覆盖上一次回测的文件。`strategy_source` 不传时使用引擎记录的
    策略类/函数源码。完整脚本会保留本地 Python 源码工作区；复杂驱动可显式设置
    strategy_entry，strategy_root 用于包含配置/数据文件的完整策略包。
    """
    if folder is None:
        task_folder = os.environ.get("BTCQUANT_REPORT_DIR")
        if task_folder:
            folder = Path(task_folder)
    if folder is None:
        root = os.environ.get("BTCQUANT_REPORTS")
        if not root:
            from .paths import data_root
            root = str(data_root() / "backtests")
        folder = Path(root) / f"notebook-{uuid4().hex}"
    folder = Path(folder)
    if (folder / "report.json").exists():
        raise FileExistsError(f"报告已存在，请使用新的目录：{folder}")
    from .strategy_archive import archive_strategy, runnable_entry
    entry = strategy_entry or runnable_entry(getattr(result, "strategy_path", None))
    run_manifest = folder / "run.json"
    if strategy_entry is None and run_manifest.is_file():
        run = json.loads(run_manifest.read_text(encoding="utf-8-sig"))
        root = (folder / "workspace").resolve()
        preserved = (root / run.get("entry", "")).resolve()
        if preserved.is_relative_to(root) and preserved.is_file():
            entry, strategy_root = preserved, root
    if entry is not None:
        archive = archive_strategy(folder, entry, strategy_root)
        metadata = {**(metadata or {}), "strategy_archive": archive}
    from .run_logging import save_events
    save_events(result.trade_events, folder)
    report = make_report(result, strategy_name=strategy_name, parameters=parameters,
                         strategy_source=strategy_source, metadata=metadata)
    write_report(report, folder, timings=result.timings)
    return folder.resolve()


def _write_json(value, target):
    temporary = None
    try:
        with tempfile.NamedTemporaryFile('w', encoding='utf-8', dir=target.parent,
                                         prefix=f'.{target.stem}-', suffix='.tmp', delete=False) as handle:
            temporary = Path(handle.name)
            handle.write(json.dumps(value, ensure_ascii=False, allow_nan=False, separators=(',', ':')))
        temporary.replace(target)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def write_report(report: dict, folder: Path, *, timings=None) -> None:
    from .result_analysis import sample_equity

    started = perf_counter()
    folder.mkdir(parents=True, exist_ok=True)
    inputs = getattr(report, "input_snapshot", None)
    if inputs is not None and "experiment" not in report:
        from .experiment import write_experiment
        report["experiment"] = write_experiment(folder, inputs, report)
    candles = getattr(report, "replay_bars", None)
    if candles is not None and "replay" not in report:
        from .market_snapshot import write_market_snapshot

        payload = {"schema_version": 1, "inst": report["config"]["inst"],
                   "timeframe": report["config"]["timeframe"], "bars": [
                       dict(ts=int(b.ts.timestamp()), open=str(b.open), high=str(b.high),
                            low=str(b.low), close=str(b.close), vol=str(b.vol), is_closed=b.is_closed)
                       for b in candles]}
        digest = write_market_snapshot(payload, folder / "market.json.gz")
        report["replay"] = {"schema_version": 1, "snapshot": "market.json.gz", "sha256": digest}
    # report.json 是完成标记，始终最后原子替换。
    # 随机临时文件，避免攻击者在报告目录预置 report.json.tmp 符号链接，
    # 把 JSON 写到目录外；写完再用原子替换。
    temporary: Path | None = None
    try:
        with tempfile.NamedTemporaryFile(
            "w",
            encoding="utf-8",
            dir=folder,
            prefix=".report-",
            suffix=".tmp",
            delete=False,
        ) as handle:
            handle.write(json.dumps(report, ensure_ascii=False, allow_nan=False, separators=(',', ':')))
            temporary = Path(handle.name)
        source_bytes = temporary.stat().st_size
        summary = {key: report[key] for key in ('schema_version', 'config', 'metrics', 'data')}
        summary['source_bytes'] = source_bytes
        overview = {**report, 'equity': sample_equity(report['equity']), 'fills': [], 'rejections': [],
                    'orders': [], 'preview': True, 'source_bytes': source_bytes}
        _write_json(summary, folder / 'summary.json')
        _write_json(overview, folder / 'overview.json')
        performance = dict(timings or {})
        performance.update(export_ms=(perf_counter() - started) * 1000, report_bytes=source_bytes,
                           overview_bytes=(folder / 'overview.json').stat().st_size,
                           chart_points=len(overview['equity']), full_points=len(report['equity']))
        from .run_logging import append_runtime
        append_runtime(folder, f"结果已保存 · 成交 {len(report['fills'])} 笔 · "
                       f"拒单 {len(report['rejections'])} 笔 · "
                       f"导出 {performance['export_ms']:.1f} ms · JSON {source_bytes} 字节")
        if timings:
            append_runtime(folder, "运行耗时 " + " · ".join(
                f"{name}={value:.1f} ms" for name, value in timings.items()
                if name.endswith("_ms") and isinstance(value, (int, float))
            ))
        for warning in report.get('warnings', []):
            append_runtime(folder, warning, level='WARNING')
        temporary.replace(folder / "report.json")
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)
