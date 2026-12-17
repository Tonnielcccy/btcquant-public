"""读取、检索与比较回测报告。

报告是桌面端、Notebook 与 SDK 之间的稳定契约：
`report.json` 保存净值及成交，`trades.json` 保存内部交易事件，`runtime.txt` 保存运行及错误。
`schema_version` 固定为 1（桌面端按这个版本解析）。本模块只读不写，
`save_backtest()` 负责写。

用法：
    from btcquant import list_reports, load_report, compare_reports

    for info in list_reports():
        print(info.modified_at, info.strategy, f"{info.total_return:+.2%}")
    report = load_report(list_reports()[0].folder)
    curve = equity_curve(report)
"""

from __future__ import annotations

import json
import os
from dataclasses import dataclass
from datetime import datetime, timezone
from decimal import Decimal, InvalidOperation
from math import isfinite
from pathlib import Path
from typing import Iterable

SCHEMA_VERSION = 1
DEFAULT_METRICS = (
    "total_return",
    "max_drawdown",
    "sharpe",
    "sortino",
    "calmar",
    "win_rate",
    "profit_factor",
    "fees",
    "funding",
)
# 报告对比默认多看一组相对/交易质量指标；`summary()` 仍保持精简。
COMPARE_METRICS = DEFAULT_METRICS + (
    "annual_return",
    "avg_loss_abs",
    "benchmark_return",
    "benchmark_volatility",
    "excess_return",
    "alpha",
    "beta",
    "tracking_error",
    "information_ratio",
)

UTC = timezone.utc


class ReportError(ValueError):
    """报告不存在、损坏或版本不兼容。"""


@dataclass(frozen=True, slots=True)
class ReportInfo:
    """报告目录的索引信息，不需要加载整份报告。"""

    folder: Path
    modified: float
    strategy: str
    inst: str
    timeframe: str
    total_return: float
    fills: int
    bars: int

    @property
    def modified_at(self) -> datetime:
        return datetime.fromtimestamp(self.modified, UTC)

    def to_dict(self) -> dict:
        return {
            "folder": str(self.folder),
            "modified": self.modified,
            "modified_at": self.modified_at.isoformat(),
            "strategy": self.strategy,
            "inst": self.inst,
            "timeframe": self.timeframe,
            "total_return": self.total_return,
            "fills": self.fills,
            "bars": self.bars,
        }


def default_reports_root() -> Path:
    """报告根目录：`BTCQUANT_REPORTS` 优先，否则是仓库的 `runtime/backtests`。"""
    env = os.environ.get("BTCQUANT_REPORTS")
    if env:
        return Path(env)
    from .paths import data_root
    return data_root() / "backtests"


def _as_report_dir(folder: str | Path) -> Path:
    path = Path(folder)
    return path.parent if path.name == "report.json" else path


def load_report(folder: str | Path) -> dict:
    """读取并校验 `report.json`，返回原始 dict（与桌面端读的是同一份）。"""
    path = _as_report_dir(folder) / "report.json"
    if not path.is_file():
        raise ReportError(f"报告不存在：{path}")
    try:
        report = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise ReportError(f"读取报告失败：{path}：{exc}") from exc

    if not isinstance(report, dict):
        raise ReportError(f"报告格式错误（不是对象）：{path}")
    version = report.get("schema_version")
    if version != SCHEMA_VERSION:
        raise ReportError(f"报告版本不兼容：{path} 是 {version!r}，需要 {SCHEMA_VERSION}")
    for key, kind in (
        ("config", dict),
        ("metrics", dict),
        ("data", dict),
        ("warnings", list),
        ("equity", list),
        ("fills", list),
        ("rejections", list),
    ):
        if not isinstance(report.get(key), kind):
            raise ReportError(f"报告缺少或损坏字段 {key!r}：{path}")
    return report


def equity_curve(report: dict) -> list[tuple[datetime, Decimal]]:
    """`[(ts, equity)]`，金额保持 Decimal（报告里存的是字符串）。"""
    curve: list[tuple[datetime, Decimal]] = []
    for row in report.get("equity", []):
        try:
            value = Decimal(str(row["equity"]))
            if not value.is_finite():
                raise ValueError("equity 非有限")
            curve.append(
                (
                    datetime.fromtimestamp(int(row["ts"]), UTC),
                    value,
                )
            )
        except (KeyError, TypeError, ValueError, InvalidOperation, OverflowError, OSError) as exc:
            raise ReportError(f"净值点损坏：{row!r}") from exc
    return curve


def fills_rows(report: dict) -> list[dict]:
    """成交明细的浅拷贝，便于直接喂给 pandas / csv。"""
    return [dict(row) for row in report.get("fills", [])]


def summary(report: dict) -> dict:
    """报告的一句话摘要：品种、周期、策略、核心指标。"""
    config = report.get("config", {})
    metrics = report.get("metrics", {})
    return {
        "inst": config.get("inst", ""),
        "timeframe": config.get("timeframe", ""),
        "start": config.get("start", ""),
        "end": config.get("end", ""),
        "strategy": config.get("strategy", ""),
        "bars": report.get("data", {}).get("bars", 0),
        "fills": len(report.get("fills", [])),
        **{key: metrics.get(key) for key in DEFAULT_METRICS},
    }


def compare_reports(
    base: dict,
    other: dict,
    metrics: Iterable[str] | None = None,
) -> dict:
    """两份报告的指标差值（`other - base`），用于 A/B 对比同一策略的不同成本/参数。"""
    keys = tuple(metrics or COMPARE_METRICS)
    base_metrics = base.get("metrics", {})
    other_metrics = other.get("metrics", {})
    rows: dict[str, dict[str, float | None]] = {}
    for key in keys:
        before = base_metrics.get(key)
        after = other_metrics.get(key)
        delta = None
        if isinstance(before, (int, float)) and isinstance(after, (int, float)):
            delta = float(after) - float(before)
        rows[key] = {"base": before, "other": after, "delta": delta}
    return {
        "base": summary(base),
        "other": summary(other),
        "metrics": rows,
    }


def list_reports(
    root: str | Path | None = None, limit: int | None = None
) -> list[ReportInfo]:
    """按修改时间倒序列出报告；损坏的目录跳过，不影响其它报告。"""
    if limit is not None and limit < 0:
        raise ValueError("limit 不能为负")
    base = Path(root) if root is not None else default_reports_root()
    if not base.is_dir():
        return []
    base_resolved = base.resolve()

    found: list[ReportInfo] = []
    for entry in base.iterdir():
        # 不跟随目录符号链接/目录联接，避免报告根里的一条链接把读取带到根目录外。
        if entry.is_symlink() or not entry.is_dir():
            continue
        try:
            if entry.resolve().parent != base_resolved:
                continue
        except (OSError, RuntimeError):
            continue
        report_path = entry / "report.json"
        try:
            modified = report_path.stat().st_mtime
            report = load_report(entry)
            config = report.get("config", {})
            metrics = report.get("metrics", {})
            total_return = metrics.get("total_return")
            if isinstance(total_return, (int, float)):
                parsed_return = float(total_return)
                if not isfinite(parsed_return):
                    parsed_return = 0.0
            else:
                parsed_return = 0.0
            found.append(
                ReportInfo(
                    folder=entry,
                    modified=modified,
                    strategy=str(config.get("strategy", "")),
                    inst=str(config.get("inst", "")),
                    timeframe=str(config.get("timeframe", "")),
                    total_return=parsed_return,
                    fills=len(report.get("fills", [])),
                    bars=int(report.get("data", {}).get("bars", 0)),
                )
            )
        except (OSError, ReportError, TypeError, ValueError):
            # 单个损坏目录不能拖垮整份列表。
            continue

    found.sort(key=lambda info: info.modified, reverse=True)
    return found[:limit] if limit is not None else found


def latest_report(root: str | Path | None = None) -> ReportInfo | None:
    """最新一份报告；没有就返回 None。"""
    reports = list_reports(root, limit=1)
    return reports[0] if reports else None


__all__ = [
    "COMPARE_METRICS",
    "DEFAULT_METRICS",
    "ReportError",
    "ReportInfo",
    "SCHEMA_VERSION",
    "compare_reports",
    "default_reports_root",
    "equity_curve",
    "fills_rows",
    "latest_report",
    "list_reports",
    "load_report",
    "summary",
]
