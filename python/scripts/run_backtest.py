#!/usr/bin/env python3
"""跑一次回测并打印报告。

用法：
    cd python
    DATABASE_URL=... python scripts/run_backtest.py \
        --inst BTC-USDT-SWAP --fast 5 --slow 20

默认区间 = 库里该品种的全部数据。
"""

from __future__ import annotations

import argparse
import os
import sys
from datetime import datetime, timezone
from decimal import Decimal
from pathlib import Path

# 允许直接 `python scripts/run_backtest.py`
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from btcquant import BacktestConfig, BacktestEngine, DataClient  # noqa: E402
from btcquant.metrics import render_text  # noqa: E402
from strategies.ma_cross import MaCrossStrategy  # noqa: E402


def parse_dt(s: str | None) -> datetime | None:
    if not s:
        return None
    dt = datetime.fromisoformat(s)
    return dt if dt.tzinfo else dt.replace(tzinfo=timezone.utc)


def main() -> int:
    ap = argparse.ArgumentParser(description="BTCQuant 回测")
    ap.add_argument("--inst", default="BTC-USDT-SWAP")
    ap.add_argument("--start", default=None, help="ISO8601，默认取库里最早")
    ap.add_argument("--end", default=None, help="ISO8601，默认取库里最新")
    ap.add_argument("--tf", default="1m", help="1m/5m/15m/1H/4H/1D …")
    ap.add_argument("--cash", default="10000")
    ap.add_argument("--fast", type=int, default=5)
    ap.add_argument("--slow", type=int, default=20)
    ap.add_argument("--size", default="10", help="每次开仓张数")
    ap.add_argument("--stop", default="0.005", help="止损比例，如 0.005")
    ap.add_argument("--take", default="0.010", help="止盈比例")
    ap.add_argument("--slippage-bps", default="1")
    ap.add_argument("--participation", default="0.1")
    ap.add_argument("--leverage", default="1")
    ap.add_argument("--csv", default=None, help="把净值曲线写到这个 csv")
    args = ap.parse_args()

    dsn = os.environ.get("DATABASE_URL")
    if not dsn:
        print("缺少 DATABASE_URL", file=sys.stderr)
        return 2

    with DataClient(dsn) as data:
        # 先把库里实际覆盖的区间查出来，避免默认区间取空
        all_bars = data.bars(args.inst, parse_dt(args.start), parse_dt(args.end), args.tf)
        if len(all_bars) == 0:
            print(f"{args.inst} 没有数据，先跑采集", file=sys.stderr)
            return 1

        print(f"数据: {args.inst} {args.tf}  {len(all_bars)} 根  "
              f"{all_bars[0].ts:%Y-%m-%d %H:%M} → {all_bars[-1].ts:%Y-%m-%d %H:%M} UTC")

        gaps = all_bars.gaps()
        if gaps:
            print(f"⚠ 数据有 {len(gaps)} 处缺口，回测结果不可信（先补数据）")
            for s, e, n, _ in gaps[:3]:
                print(f"   {s:%m-%d %H:%M} → {e:%m-%d %H:%M} 缺 {n} 根")

        cfg = BacktestConfig(
            inst=args.inst,
            start=all_bars[0].ts,
            end=all_bars[-1].ts,
            initial_cash=Decimal(args.cash),
            timeframe=args.tf,
            slippage_bps=Decimal(args.slippage_bps),
            participation_cap=Decimal(args.participation),
            leverage=Decimal(args.leverage),
        )
        strategy = MaCrossStrategy(
            fast=args.fast,
            slow=args.slow,
            size=args.size,
            stop_pct=args.stop,
            take_pct=args.take,
            inst=args.inst,
        )
        result = BacktestEngine(data, strategy, cfg).run()

    print(render_text(result, f"{args.inst} / MA({args.fast},{args.slow})"))

    if result.fills:
        by_tag: dict[str, int] = {}
        for f in result.fills:
            by_tag[f.tag or "untagged"] = by_tag.get(f.tag or "untagged", 0) + 1
        print("成交分布:", ", ".join(f"{k}={v}" for k, v in sorted(by_tag.items())))

    if result.rejected:
        reasons: dict[str, int] = {}
        for o in result.rejected:
            reasons[o.reject_reason] = reasons.get(o.reject_reason, 0) + 1
        print("拒单原因:", ", ".join(f"{k}×{v}" for k, v in reasons.items()))

    if args.csv:
        Path(args.csv).write_text(
            "ts,equity,cash,position\n"
            + "".join(f"{p.ts.isoformat()},{p.equity},{p.cash},{p.position}\n" for p in result.equity),
            encoding="utf-8",
        )
        print(f"净值曲线已写入 {args.csv}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
