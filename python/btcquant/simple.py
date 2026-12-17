"""函数式回测 API：不写类、不拼 `BacktestConfig`，调用函数即可。

适合两类使用者：

* 只想快速验证一个想法，不想先学 `Strategy` / `BacktestConfig`；
* Notebook / 脚本里已经有一个 `on_bar(ctx, bar)` 函数，直接传进来。

底层仍然是同一个确定性回测引擎；函数式 API 只是薄适配层，不会绕过
next-bar 成交、`Decimal` 记账、数据缺口和 OKX 产品规则。

示例::

    from btcquant import backtest

    def strategy(ctx, bar):
        closes = ctx.state.setdefault("closes", [])
        closes.append(bar.close)
        if len(closes) < 20:
            return
        if sum(closes[-20:]) / 20 < bar.close and ctx.position == 0:
            ctx.buy(0.01)

    result = backtest("BTC-USDT", start=..., end=..., strategy=strategy)
"""

from __future__ import annotations

import inspect
from datetime import datetime
from decimal import Decimal, InvalidOperation
from typing import Callable

from .broker import Fees, Order, OrderType, Side
from .data import Bar, BarSeries, Instrument
from .engine import BacktestConfig, BacktestEngine, BacktestResult
from .http_data import HttpDataClient
from .rules import MarketRules, rules_for, validate_options
from .strategy import AccountView, Context, Strategy, validate_callable_source

ZERO = Decimal(0)
ONE = Decimal(1)

StrategyFunction = Callable[["SimpleContext", Bar], None]


class SimpleContext:
    """函数式策略看到的上下文：品种已经绑定，直接 `buy/sell/close`。

    它只是 `Context` 的薄包装，不改变撮合规则：
    `buy/sell` 下的单仍然最早在下一根 K 线成交。
    """

    __slots__ = ("_ctx", "inst")

    def __init__(self, ctx: Context, inst: str):
        self._ctx = ctx
        self.inst = inst

    @property
    def now(self) -> datetime:
        return self._ctx.now

    @property
    def cash(self) -> Decimal:
        return self._ctx.cash

    @property
    def equity(self) -> Decimal:
        return self._ctx.equity

    @property
    def state(self) -> dict:
        return self._ctx.state

    @property
    def position(self) -> Decimal:
        """USDT 模型中的当前持仓金额（带方向）；旧历史配置保留原单位。"""
        return self._ctx.position(self.inst).sz

    @property
    def avg_price(self) -> Decimal:
        return self._ctx.position(self.inst).avg_px

    def account(self) -> AccountView:
        return self._ctx.account(self.inst)

    def buy(
        self,
        sz: Decimal | str | int | float,
        *,
        type: OrderType | str = OrderType.MARKET,
        px: Decimal | str | None = None,
        reduce_only: bool = False,
        tag: str = "",
        coid: str | None = None,
        trigger_source: str = "last",
    ) -> Order:
        return self._ctx.submit(
            self.inst,
            Side.BUY,
            sz,
            type=type,
            px=px,
            reduce_only=reduce_only,
            tag=tag,
            coid=coid,
            trigger_source=trigger_source,
        )

    def sell(
        self,
        sz: Decimal | str | int | float,
        *,
        type: OrderType | str = OrderType.MARKET,
        px: Decimal | str | None = None,
        reduce_only: bool = False,
        tag: str = "",
        coid: str | None = None,
        trigger_source: str = "last",
    ) -> Order:
        return self._ctx.submit(
            self.inst,
            Side.SELL,
            sz,
            type=type,
            px=px,
            reduce_only=reduce_only,
            tag=tag,
            coid=coid,
            trigger_source=trigger_source,
        )

    def close(self, tag: str = "exit") -> None:
        """平掉当前品种全部持仓（下一根开盘成交）。"""
        self._ctx.close_position(self.inst, tag=tag)

    def cancel(self, coid: str) -> bool:
        return self._ctx.cancel(coid)

    def cancel_tag(self, tag: str) -> int:
        return self._ctx.cancel_tag(self.inst, tag)


class _FunctionStrategy(Strategy):
    """把用户函数适配成引擎认识的 Strategy；用户不需要看到这个类。"""

    def __init__(
        self,
        inst: str,
        on_bar: StrategyFunction,
        *,
        on_start: Callable[[SimpleContext], None] | None = None,
        on_fill: Callable[[SimpleContext, object], None] | None = None,
        on_funding: Callable[[SimpleContext, Decimal, Decimal], None] | None = None,
        on_data_gap: Callable[[SimpleContext, datetime, datetime, int], None] | None = None,
        on_end: Callable[[SimpleContext], None] | None = None,
    ):
        self.inst = inst
        self._on_bar = on_bar
        self._on_start = on_start
        self._on_fill = on_fill
        self._on_funding = on_funding
        self._on_data_gap = on_data_gap
        self._on_end = on_end

    def _wrap(self, ctx: Context) -> SimpleContext:
        return SimpleContext(ctx, self.inst)

    def on_start(self, ctx: Context) -> None:
        if self._on_start is not None:
            self._on_start(self._wrap(ctx))

    def on_bar(self, ctx: Context, bar: Bar) -> None:
        self._on_bar(self._wrap(ctx), bar)

    def on_fill(self, ctx: Context, fill) -> None:
        if self._on_fill is not None:
            self._on_fill(self._wrap(ctx), fill)

    def on_funding(self, ctx: Context, rate: Decimal, payment: Decimal) -> None:
        if self._on_funding is not None:
            self._on_funding(self._wrap(ctx), rate, payment)

    def on_data_gap(self, ctx: Context, start: datetime, end: datetime, missing: int) -> None:
        if self._on_data_gap is not None:
            self._on_data_gap(self._wrap(ctx), start, end, missing)

    def on_end(self, ctx: Context) -> None:
        if self._on_end is not None:
            self._on_end(self._wrap(ctx))


def _check_callbacks(
    strategy: StrategyFunction,
    *,
    on_start=None,
    on_fill=None,
    on_funding=None,
    on_data_gap=None,
    on_end=None,
) -> None:
    if not callable(strategy):
        raise TypeError("strategy 必须是一个可调用函数，签名为 strategy(ctx, bar)")
    for name, fn in (
        ("strategy", strategy),
        ("on_start", on_start),
        ("on_fill", on_fill),
        ("on_funding", on_funding),
        ("on_data_gap", on_data_gap),
        ("on_end", on_end),
    ):
        if fn is None:
            continue
        if not callable(fn):
            raise TypeError(f"{name} 必须是可调用函数")
        validate_callable_source(fn)


def _to_decimal(value: object, name: str) -> Decimal:
    try:
        out = Decimal(str(value))
    except (InvalidOperation, ValueError, TypeError) as exc:
        raise ValueError(f"{name} 不是有效数字：{value!r}") from exc
    if not out.is_finite():
        raise ValueError(f"{name} 必须是有限数")
    return out


def backtest(
    inst: str,
    start: datetime,
    end: datetime,
    strategy: StrategyFunction,
    *,
    timeframe: str = "5m",
    cash: Decimal | str | int | float = "10000",
    leverage: Decimal | str | int | float = "1",
    fees: Fees | None = None,
    slippage_bps: Decimal | str | int | float = "1",
    participation_cap: Decimal | str | int | float = "0.1",
    include_funding: bool | None = None,
    allow_liquidation: bool | None = None,
    use_position_tiers: bool | None = None,
    maintenance_margin_ratio: Decimal | str | int | float = "0.005",
    data=None,
    on_start: Callable[[SimpleContext], None] | None = None,
    on_fill: Callable[[SimpleContext, object], None] | None = None,
    on_funding: Callable[[SimpleContext, Decimal, Decimal], None] | None = None,
    on_data_gap: Callable[[SimpleContext, datetime, datetime, int], None] | None = None,
    on_end: Callable[[SimpleContext], None] | None = None,
    simulation=None,
    order_unit="native",
    execution_mode="auto",
    mark_price_mode="auto",
) -> BacktestResult:
    """用函数跑一次回测。

    `strategy(ctx, bar)` 每根完整收盘 K 线调用一次。它只需要调用
    `ctx.buy(...)` / `ctx.sell(...)` / `ctx.close()`，不需要定义类。

    现货和永续的差异自动处理：

    - **SPOT**：`size` 单位是 base（例如 BTC），默认不启用资金费/强平/阶梯，
      不能做空，不能传 `leverage > 1`；卖出超过持仓会被拒绝。
    - **SWAP**：`size` 单位是张，默认启用资金费/强平/阶梯，可做空；杠杆不能
      超过该品种的 `maxLever`。

    只想用默认规则时，只传 `inst/start/end/strategy` 即可。
    """
    if fees is not None and not isinstance(fees, Fees):
        raise TypeError("fees 必须是 btcquant.Fees 或 None")
    from .simulation import ACTIVE_SIMULATION
    runtime=ACTIVE_SIMULATION.get()
    if runtime is not None:
        is_swap=inst.endswith("-SWAP")
        config=BacktestConfig(inst=inst,start=start,end=end,initial_cash=_to_decimal(cash,"cash"),timeframe=timeframe,
            fees=fees,leverage=_to_decimal(leverage,"leverage"),slippage_bps=_to_decimal(slippage_bps,"slippage_bps"),
            participation_cap=_to_decimal(participation_cap,"participation_cap"),
            include_funding=is_swap if include_funding is None else include_funding,
            allow_liquidation=is_swap if allow_liquidation is None else allow_liquidation,
            use_position_tiers=is_swap if use_position_tiers is None else use_position_tiers,
            maintenance_margin_ratio=_to_decimal(maintenance_margin_ratio,"maintenance_margin_ratio"),simulation=simulation,order_unit=order_unit,
            execution_mode=execution_mode,mark_price_mode=mark_price_mode)
        adapter=_FunctionStrategy(inst,strategy,on_start=on_start,on_fill=on_fill,on_funding=on_funding,on_data_gap=on_data_gap,on_end=on_end)
        return runtime.run(adapter,config)
    data = data or HttpDataClient()
    instrument: Instrument = data.instrument(inst)
    market = rules_for(instrument)

    include_funding = market.supports_funding if include_funding is None else include_funding
    allow_liquidation = (
        market.supports_liquidation if allow_liquidation is None else allow_liquidation
    )
    use_position_tiers = (
        market.supports_position_tiers if use_position_tiers is None else use_position_tiers
    )
    lev = _to_decimal(leverage, "leverage")
    market = validate_options(
        instrument,
        leverage=lev,
        include_funding=include_funding,
        allow_liquidation=allow_liquidation,
        use_position_tiers=use_position_tiers,
    )

    _check_callbacks(
        strategy,
        on_start=on_start,
        on_fill=on_fill,
        on_funding=on_funding,
        on_data_gap=on_data_gap,
        on_end=on_end,
    )

    config = BacktestConfig(
        inst=inst,
        start=start,
        end=end,
        initial_cash=_to_decimal(cash, "cash"),
        timeframe=timeframe,
        slippage_bps=_to_decimal(slippage_bps, "slippage_bps"),
        participation_cap=_to_decimal(participation_cap, "participation_cap"),
        leverage=lev,
        allow_liquidation=allow_liquidation,
        include_funding=include_funding,
        maintenance_margin_ratio=_to_decimal(
            maintenance_margin_ratio, "maintenance_margin_ratio"
        ),
        use_position_tiers=use_position_tiers,
        fees=fees,
        simulation=simulation,
        order_unit=order_unit,
        execution_mode=execution_mode,
        mark_price_mode=mark_price_mode,
    )
    strategy_adapter = _FunctionStrategy(
        inst,
        strategy,
        on_start=on_start,
        on_fill=on_fill,
        on_funding=on_funding,
        on_data_gap=on_data_gap,
        on_end=on_end,
    )
    return _run_engine(data, strategy_adapter, config, strategy)


def _run_engine(data, strategy_adapter, config, user_strategy):
    """跑引擎，并把用户函数的源码挂到结果上（报告用它算 strategy_hash）。"""
    result = BacktestEngine(data, strategy_adapter, config).run()
    try:
        result.strategy_source = inspect.getsource(user_strategy)
    except (OSError, TypeError):
        # 取不到源码时保留适配器源码或 None，不影响回测本身。
        pass
    return result


def fetch_bars(
    inst: str,
    start: datetime,
    end: datetime,
    timeframe: str = "1m",
    *,
    data=None,
) -> BarSeries:
    """取 K 线；不写数据客户端类，直接返回 `BarSeries`。"""
    data = data or HttpDataClient()
    return data.bars(inst, start, end, timeframe)


def get_instrument(inst: str, *, data=None) -> Instrument:
    """取品种参数（`lot_sz` / `ct_val` / `max_lever` 等）。"""
    data = data or HttpDataClient()
    return data.instrument(inst)


def market_rules(inst: str, *, data=None) -> MarketRules:
    """取该品种的 OKX 规则：数量单位、能否做空、是否支持杠杆/资金费/强平。"""
    return rules_for(get_instrument(inst, data=data))


def buy_and_hold(
    inst: str,
    start: datetime,
    end: datetime,
    size: Decimal | str | int | float,
    **kwargs,
) -> BacktestResult:
    """买入一次并持有到期；`size` 的单位由品种决定（现货=币，永续=张）。"""
    amount = _to_decimal(size, "size")
    if amount <= ZERO:
        raise ValueError("size 必须大于 0")

    def strategy(ctx: SimpleContext, bar: Bar) -> None:
        if ctx.state.get("bought"):
            return
        ctx.buy(amount, tag="buy_and_hold")
        ctx.state["bought"] = True

    return backtest(inst, start, end, strategy, **kwargs)


__all__ = [
    "backtest",
    "buy_and_hold",
    "fetch_bars",
    "get_instrument",
    "market_rules",
]
