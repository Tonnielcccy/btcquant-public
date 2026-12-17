#!/usr/bin/env python3
"""在**真实数据**上验"无未来函数"。

做法：同一策略、同一份数据，只把 `end` 截断到不同位置，比对切点之前的成交。
理论上（也是契约 §8 的要求）这些成交必须逐笔一致；只要实现里偷看过一眼未来，
就一定对不上。

合成数据能抓逻辑错误，真实数据还能抓这些：
  * 缺口处理（真实数据有缺口时，引擎会不会"跳着用下一根"）
  * 资金费率对齐（结算点落在 K 线边界上）
  * 跨日/跨月分区边界

用法：
    python scripts/verify_no_lookahead.py --inst BTC-USDT-SWAP --cuts 0.4,0.6,0.8
"""

from __future__ import annotations

import argparse
import os
import sys
from decimal import Decimal
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from btcquant import BacktestConfig, BacktestEngine, DataClient  # noqa: E402
from strategies.ma_cross import MaCrossStrategy  # noqa: E402


def run(data: DataClient, inst: str, start, end, side: str):
    cfg = BacktestConfig(
        inst=inst,
        start=start,
        end=end,
        initial_cash=Decimal("10000"),
        leverage=Decimal("2"),
        participation_cap=Decimal("0.1"),
    )
    return BacktestEngine(data, MaCrossStrategy(size=side, inst=inst), cfg).run()


def key(f):
    return (f.ts, f.px, f.sz, f.side)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--inst", default="BTC-USDT-SWAP")
    ap.add_argument("--cuts", default="0.4,0.6,0.8", help="按比例取切点")
    ap.add_argument("--size", default="10")
    args = ap.parse_args()

    dsn = os.environ.get("DATABASE_URL")
    if not dsn:
        print("缺少 DATABASE_URL", file=sys.stderr)
        return 2

    with DataClient(dsn) as data:
        bars = data.bars(args.inst)
        if len(bars) < 500:
            print(f"数据太少（{len(bars)} 根），先跑采集", file=sys.stderr)
            return 1

        start, last = bars[0].ts, bars[-1].ts
        print(f"数据: {args.inst} {len(bars)} 根  {start:%Y-%m-%d %H:%M} → {last:%Y-%m-%d %H:%M} UTC")

        full = run(data, args.inst, start, last, args.size)
        if not full.fills:
            # 0 笔成交的"一致性"是废话，必须先证明策略真的动了手
            print("全长回测 0 笔成交 —— 这个检查没有意义。", file=sys.stderr)
            print(f"拒单 {len(full.rejected)} 笔：", file=sys.stderr)
            for o in full.rejected[:5]:
                print(f"  {o.inst} {o.side} {o.sz} -> {o.reject_reason}", file=sys.stderr)
            print("提示：现货的 size 单位是币，合约是张，别用同一个值。", file=sys.stderr)
            return 1
        print(f"全长回测: {len(full.fills)} 笔成交，收益 {full.metrics['total_return']:+.3%}\n")

        failed = 0
        for ratio in args.cuts.split(","):
            r = float(ratio)
            idx = int(len(bars) * r)
            cut = bars[idx].ts

            part = run(data, args.inst, start, cut, args.size)
            a = [key(f) for f in full.fills if f.ts < cut]
            b = [key(f) for f in part.fills if f.ts < cut]

            ok = a == b
            status = "✅" if ok else "❌"
            print(f"{status} 截断到 {r:.0%} ({cut:%m-%d %H:%M})  切点前成交 {len(a)} vs {len(b)}")
            if not ok:
                failed += 1
                # 打印第一处差异，方便定位
                for i, (x, y) in enumerate(zip(a, b)):
                    if x != y:
                        print(f"   第一处差异 @#{i}:")
                        print(f"     全长: {x}")
                        print(f"     截断: {y}")
                        break
                if len(a) != len(b):
                    print(f"     [31m长度不同：{len(a)} vs {len(b)}[0m")

    print()
    if failed:
        print(f"❌ {failed} 个切点不一致 —— 存在未来函数，先别信任何回测结果")
        return 1
    print("✅ 全部切点一致：引擎没有偷看未来")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
