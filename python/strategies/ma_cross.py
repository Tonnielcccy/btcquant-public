"""双均线测试策略。可将本文件直接导入桌面回测或本地模拟。

脚本入口用 USDT 金额，在分钟收盘时检查止损和止盈。
桌面表单及数据库工具沿用原生数量和 STOP、LIMIT 保护单。
"""

from __future__ import annotations

import os
from datetime import datetime, timedelta, timezone
from decimal import ROUND_DOWN, Decimal

from btcquant import BacktestConfig, BacktestEngine, HttpDataClient, render_text, save_backtest
from btcquant.broker import OrderStatus, OrderType, Side
from btcquant.strategy import Strategy

D = Decimal


class MaCrossStrategy(Strategy):
    """快线高于慢线时做多，默认止损 0.5%、止盈 1.0%。"""

    inst = "BTC-USDT-SWAP"  # 默认值，构造时可覆盖（现货/永续单位不同）

    def __init__(
        self,
        fast: int = 5,
        slow: int = 20,
        size: str = "10",
        stop_pct: str = "0.005",
        take_pct: str = "0.010",
        inst: str = "BTC-USDT-SWAP",
        tick_size: str = "0.1",
        close_only: bool = False,
    ):
        self.close_only = close_only
        self.inst = inst
        self.fast = fast
        self.slow = slow
        self.size = D(size)
        self.stop_pct = D(stop_pct)
        self.take_pct = D(take_pct)
        self.tick_size = D(tick_size)
        self.closes: list[Decimal] = []
        self.entry_px: Decimal | None = None
        self.exit_reason = None
        self.pending = None

    def on_start(self, ctx) -> None:
        self.closes = []
        self.entry_px = None
        self.exit_reason = None
        self.pending = None

    # ------------------------------------------------------------------

    def on_bar(self, ctx, bar) -> None:
        self.closes.append(bar.close)
        del self.closes[: -self.slow - 1]
        pos = ctx.position(self.inst)
        ready = len(self.closes) > self.slow
        fast_ma = sum(self.closes[-self.fast :]) / D(self.fast)
        slow_ma = sum(self.closes[-self.slow :]) / D(self.slow)

        if self.close_only:
            # submit 返回快照。成交由 on_fill 确认，下一分钟撤销未成交意图。
            if self.pending:
                ctx.cancel(self.pending)
                self.pending = None
                return
            order = None
            if pos.sz > 0:
                if self.exit_reason is None:
                    if bar.close <= pos.avg_px * (1 - self.stop_pct):
                        self.exit_reason = "sl"
                    elif bar.close >= pos.avg_px * (1 + self.take_pct):
                        self.exit_reason = "tp"
                    elif ready and fast_ma < slow_ma:
                        self.exit_reason = "cross_exit"
                if self.exit_reason:
                    order = ctx.submit(
                        self.inst, Side.SELL, pos.sz, tag=self.exit_reason,
                        reduce_only=True, close_all=True,
                    )
            elif not pos.sz:
                self.exit_reason = None
                if ready and fast_ma > slow_ma:
                    order = ctx.submit(self.inst, Side.BUY, self.size, tag="entry")
            if order is not None and order.status is OrderStatus.PENDING:
                self.pending = order.coid
            return

        if not ready:
            return
        busy = pos.sz != 0 or self.entry_px is not None

        if fast_ma > slow_ma and not busy:
            order = ctx.submit(self.inst, Side.BUY, self.size, tag="entry")
            if order.status is OrderStatus.REJECTED:
                return
            self.entry_px = bar.close  # 占位，真实成交价在 on_fill 里修正

        elif fast_ma < slow_ma and pos.sz != 0:
            ctx.cancel_tag(self.inst, "sl")
            ctx.cancel_tag(self.inst, "tp")
            ctx.close_position(self.inst, tag="cross_exit")
            self.entry_px = None

    # ------------------------------------------------------------------

    def on_data_gap(self, ctx, start, end, missing):
        if self.close_only:
            self.closes.clear()

    def on_fill(self, ctx, fill) -> None:
        if self.close_only:
            if fill.coid == self.pending:
                self.pending = None
            if not ctx.position(self.inst).sz:
                self.exit_reason = None
            return
        if fill.tag == "entry":
            self.entry_px = fill.px
            self._place_protection(ctx, fill.px)
        elif fill.tag in ("sl", "tp"):
            # 一侧保护单成交后，把另一侧撤掉，避免留下幽灵挂单
            ctx.cancel_tag(self.inst, "tp" if fill.tag == "sl" else "sl")
            self.entry_px = None
        elif fill.tag == "cross_exit":
            ctx.cancel_tag(self.inst, "sl")
            ctx.cancel_tag(self.inst, "tp")
            self.entry_px = None

    def _place_protection(self, ctx, entry: Decimal) -> None:
        """挂交易所侧的保护单：止损 STOP + 止盈 LIMIT，都是 reduce_only。"""
        sl_px = ((entry * (D(1) - self.stop_pct)) / self.tick_size).to_integral_value(rounding=ROUND_DOWN) * self.tick_size
        tp_px = ((entry * (D(1) + self.take_pct)) / self.tick_size).to_integral_value(rounding=ROUND_DOWN) * self.tick_size

        ctx.submit(
            self.inst,
            Side.SELL,
            self.size,
            type=OrderType.STOP,
            px=sl_px,
            reduce_only=True,
            tag="sl",
        )
        ctx.submit(
            self.inst,
            Side.SELL,
            self.size,
            type=OrderType.LIMIT,
            px=tp_px,
            reduce_only=True,
            tag="tp",
        )


def main():
    # 仅在启动时选择最近四小时，离线重跑用原实验的结束时间。
    frozen_end = os.environ.get("BTCQUANT_REPLAY_END")
    end = (
        datetime.fromisoformat(frozen_end)
        if frozen_end
        else datetime.now(timezone.utc).replace(second=0, microsecond=0) - timedelta(minutes=2)
    )
    config = BacktestConfig(
        inst="BTC-USDT", start=end - timedelta(hours=4), end=end, timeframe="1m",
        initial_cash="10000", order_unit="USDT",
    )
    params = dict(fast=5, slow=20, size="100", stop_pct="0.005", take_pct="0.010")
    strategy = MaCrossStrategy(inst=config.inst, close_only=True, **params)
    result = BacktestEngine(HttpDataClient(), strategy, config).run()
    print(render_text(result))
    print(save_backtest(result, strategy_name="双均线测试", parameters=params))


if __name__ == "__main__":
    main()
