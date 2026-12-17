"""`python -m btcquant`：不打开桌面也能用的最小命令行。

子命令：
    health                         服务与数据库状态
    bars BTC-USDT --tf 5m --limit 20 [--csv out.csv]
    reports list [--root DIR] [--limit N]
    reports show FOLDER [--json]
    reports latest
    version

设计：只读、只走本地 HTTP；不提供"运行任意脚本"的入口（那由桌面端负责，
且需要工作目录/环境变量约定）。
"""

from __future__ import annotations

import argparse
import csv
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

from . import __version__
from .api import ApiClient, ApiError
from .report import (
    ReportError,
    default_reports_root,
    latest_report,
    list_reports,
    load_report,
    summary,
)

UTC = timezone.utc


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="btcquant",
        description="BTCQuant Python SDK 命令行（只读本地服务）",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("health", help="查看服务与数据库状态")
    sub.add_parser("status", help="查看采集链路与各品种数据缺口")
    sub.add_parser("version", help="打印 SDK 版本")

    bars = sub.add_parser("bars", help="打印/导出 K 线")
    bars.add_argument("inst")
    bars.add_argument("--tf", default="1m", help="周期，默认 1m")
    bars.add_argument("--limit", type=int, default=20)
    bars.add_argument("--end", type=int, default=None, help="只要这个 unix 秒之前的")
    bars.add_argument("--csv", type=Path, default=None, help="写到 CSV 而不是打印")

    reports = sub.add_parser("reports", help="列出/查看回测报告")
    reports.add_argument("action", choices=("list", "show", "latest"))
    reports.add_argument("folder", nargs="?", default=None, help="show 用的报告目录")
    reports.add_argument("--root", type=Path, default=None)
    reports.add_argument("--limit", type=int, default=20)
    reports.add_argument("--json", action="store_true", help="show 输出原始 JSON")
    replay = sub.add_parser("replay", help="使用完整归档离线重跑并核对结果")
    replay.add_argument("folder", type=Path)
    replay.add_argument("--output", type=Path)
    replay.add_argument("--timeout", type=int, default=600)
    return parser


def _cmd_health() -> int:
    client = ApiClient()
    try:
        health = client.health()
    except ApiError as exc:
        print(f"服务不可用：{exc}", file=sys.stderr)
        return 1
    print(json.dumps(health, ensure_ascii=False, indent=2, sort_keys=True))
    return 0


def _cmd_status() -> int:
    try:
        status = ApiClient().status()
    except ApiError as exc:
        print(f"服务不可用：{exc}", file=sys.stderr)
        return 1
    print(json.dumps(status, ensure_ascii=False, indent=2, sort_keys=True))
    return 0


def _cmd_bars(args: argparse.Namespace) -> int:
    if args.limit < 1:
        print("--limit 必须 ≥ 1", file=sys.stderr)
        return 2
    try:
        rows = ApiClient().candles(args.inst, tf=args.tf, limit=args.limit, end=args.end)
    except ApiError as exc:
        print(f"取数失败：{exc}", file=sys.stderr)
        return 1

    if args.csv is not None:
        args.csv.parent.mkdir(parents=True, exist_ok=True)
        with args.csv.open("w", encoding="utf-8-sig", newline="") as handle:
            writer = csv.writer(handle)
            writer.writerow(["ts", "open", "high", "low", "close", "vol", "closed"])
            for row in rows:
                writer.writerow(
                    [row["ts"], row["o"], row["h"], row["l"], row["c"], row["v"], row.get("closed")]
                )
        print(f"{len(rows)} 根 → {args.csv}")
        return 0

    print(f"{'时间 (UTC)':<20} {'开':>10} {'高':>10} {'低':>10} {'收':>10} {'量':>14}")
    for row in rows:
        stamp = datetime.fromtimestamp(int(row["ts"]), UTC).strftime("%Y-%m-%d %H:%M")
        print(
            f"{stamp:<20} {row['o']:>10} {row['h']:>10} {row['l']:>10} "
            f"{row['c']:>10} {row['v']:>14}"
        )
    return 0


def _cmd_reports(args: argparse.Namespace) -> int:
    if args.action == "list":
        infos = list_reports(args.root, limit=args.limit)
        if not infos:
            print(f"没有报告（{args.root or default_reports_root()}）")
            return 0
        for info in infos:
            print(
                f"{info.modified_at:%Y-%m-%d %H:%M:%S}  {info.strategy or '?':<20} "
                f"{info.inst:<16} {info.timeframe:<5} 收益 {info.total_return:+.2%}  "
                f"{info.fills} 笔  {info.folder}"
            )
        return 0

    if args.action == "latest":
        info = latest_report(args.root)
        if info is None:
            print("没有报告", file=sys.stderr)
            return 1
        print(json.dumps(info.to_dict(), ensure_ascii=False, indent=2))
        return 0

    if not args.folder:
        print("reports show 需要报告目录", file=sys.stderr)
        return 2
    try:
        report = load_report(args.folder)
    except ReportError as exc:
        print(f"读取失败：{exc}", file=sys.stderr)
        return 1
    if args.json:
        print(json.dumps(report, ensure_ascii=False, indent=2))
        return 0
    info = summary(report)
    print(f"{info['strategy'] or '?'} · {info['inst']} {info['timeframe']}")
    print(f"{info['start']} → {info['end']}   {info['bars']} 根 / {info['fills']} 笔")
    for key, value in info.items():
        if key in ("inst", "timeframe", "start", "end", "strategy", "bars", "fills"):
            continue
        if isinstance(value, float):
            print(f"{key:<20} {value:+.4f}")
        elif value is not None:
            print(f"{key:<20} {value}")
    warnings = report.get("warnings", [])
    for warning in warnings:
        print(f"! {warning}")
    return 0


def main(argv: list[str] | None = None) -> int:
    # Windows 控制台可能是 cp936：窄编码下宁可替换字符，也不要因为一个
    # 箭头/间隔号把整条命令打成 UnicodeEncodeError。
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(errors="replace")
    args = _parser().parse_args(argv)
    if args.command == "version":
        print(__version__)
        return 0
    if args.command == "replay":
        from .experiment import replay_script
        try:
            print(replay_script(args.folder, args.output, timeout=args.timeout))
            return 0
        except (OSError, ValueError, TimeoutError) as exc:
            print(str(exc), file=sys.stderr)
            return 1
    if args.command == "health":
        return _cmd_health()
    if args.command == "status":
        return _cmd_status()
    if args.command == "bars":
        return _cmd_bars(args)
    if args.command == "reports":
        return _cmd_reports(args)
    return 2  # pragma: no cover


if __name__ == "__main__":
    raise SystemExit(main())
