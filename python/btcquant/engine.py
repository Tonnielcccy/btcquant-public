"""回测引擎：把 K 线、资金费率按全序喂给策略，并记录净值。"""

from __future__ import annotations

import inspect
from dataclasses import dataclass, field
from datetime import datetime, timezone
from decimal import Decimal, InvalidOperation
from time import perf_counter

from . import metrics
from .broker import BacktestBroker, Fees, Fill, Liquidation, Order
from .data import BarSeries, DataClient, normalize_funding, timeframe_minutes
from .strategy import Context, Strategy, validate_strategy_source
from .preflight import check_funding, check_listing, check_prices
from .timeframes import calendar_kind, shift_open

ZERO = Decimal(0)


@dataclass(slots=True)
class BacktestConfig:
    inst: str
    start: datetime
    end: datetime
    initial_cash: Decimal = Decimal("10000")
    timeframe: str = "1m"
    slippage_bps: Decimal = Decimal("1")
    participation_cap: Decimal = Decimal("0.1")
    leverage: Decimal = Decimal("1")
    allow_liquidation: bool = True
    include_funding: bool = True
    maintenance_margin_ratio: Decimal = Decimal("0.005")
    use_position_tiers: bool = True
    fees: Fees | None = None
    simulation: object = None
    order_unit: str = "native"
    execution_mode: str = "auto"
    mark_price_mode: str = "auto"

    def __post_init__(self) -> None:
        """尽早失败：把错误配置挡在取数/撮合之前，并给出可读原因。"""
        from .simulation import settings

        self.simulation = settings(self.simulation)
        if self.execution_mode not in ("auto", "minute", "bar"):
            raise ValueError("execution_mode 需要是 auto/minute/bar")
        if self.mark_price_mode not in ("auto", "required", "trade"):
            raise ValueError("mark_price_mode 需要是 auto/required/trade")
        if self.order_unit not in ("USDT", "native"):
            raise ValueError("order_unit 需要是 USDT")
        if not self.inst:
            raise ValueError("inst 不能为空")
        if not isinstance(self.start, datetime) or not isinstance(self.end, datetime):
            raise ValueError("start/end 必须是 datetime")
        if self.start.tzinfo is None or self.end.tzinfo is None:
            raise ValueError("start/end 需要带时区（UTC），否则与 K 线时间无法比较")
        self.start, self.end = (
            self.start.astimezone(timezone.utc),
            self.end.astimezone(timezone.utc),
        )
        if self.end <= self.start:
            raise ValueError("end 必须晚于 start；区间为 [start, end)")
        # 周期名在聚合时才会用到，但配错时应该在构造阶段就报错
        if not isinstance(self.timeframe, str):
            raise ValueError("timeframe 必须是字符串，例如 '5m'")
        timeframe_minutes(self.timeframe)

        for name in (
            "initial_cash",
            "slippage_bps",
            "participation_cap",
            "leverage",
            "maintenance_margin_ratio",
        ):
            value = getattr(self, name)
            if not isinstance(value, Decimal):
                try:
                    value = Decimal(str(value))
                except (InvalidOperation, ValueError, TypeError) as exc:
                    raise ValueError(f"{name} 不是有效数字：{value!r}") from exc
                setattr(self, name, value)
            if not value.is_finite():
                raise ValueError(f"{name} 必须是有限数")
        if self.initial_cash <= 0:
            raise ValueError("initial_cash 必须大于 0")
        if self.slippage_bps < 0:
            raise ValueError("slippage_bps 不能为负")
        if not 0 < self.participation_cap <= 1:
            raise ValueError("participation_cap 必须在 (0, 1]")
        if self.leverage < 1:
            raise ValueError("leverage 必须至少为 1")
        if not 0 <= self.maintenance_margin_ratio < 1:
            raise ValueError("maintenance_margin_ratio 必须在 [0, 1)")


@dataclass(slots=True)
class EquityPoint:
    ts: datetime
    equity: Decimal
    cash: Decimal
    position: Decimal
    price: Decimal | None = None


@dataclass(slots=True)
class BacktestResult:
    config: BacktestConfig
    equity: list[EquityPoint]
    fills: list[Fill]
    rejected: list[Order]
    gaps: list[tuple]
    liquidated: bool = False
    metrics: dict = field(default_factory=dict)
    data_summary: dict = field(default_factory=dict)
    # 策略源码（能取到就存），供报告计算 strategy_hash；不参与结果比较/打印。
    strategy_source: str | None = field(default=None, compare=False, repr=False)
    timings: dict = field(default_factory=dict, compare=False)
    strategy_path: str | None = field(default=None, compare=False, repr=False)
    orders: list[Order] = field(default_factory=list, repr=False)
    trade_events: list[dict] = field(default_factory=list, repr=False, compare=False)
    replay_bars: object = field(default=None, repr=False, compare=False)
    input_snapshot: object = field(default=None, repr=False, compare=False)

    @property
    def final_equity(self) -> Decimal:
        return self.equity[-1].equity if self.equity else self.config.initial_cash


def _strategy_path(strategy):
    target = getattr(strategy, "_on_bar", None)
    if not callable(target):
        target = type(strategy)
    try:
        return inspect.getsourcefile(target)
    except (TypeError, OSError):
        return None


class BacktestEngine:
    def __init__(
        self,
        data: DataClient,
        strategy: Strategy,
        config: BacktestConfig,
    ):
        self.data = data
        self.strategy = strategy
        self.config = config

    def run(self) -> BacktestResult:
        from .simulation import ACTIVE_SIMULATION

        runtime = ACTIVE_SIMULATION.get()
        if runtime is not None:
            return runtime.run(self.strategy, self.config)
        from .experiment import RecordingData
        from .run_logging import begin_run, trade_recording

        with trade_recording() as log:
            start = len(log.events)
            begin_run(self.config.start, self.config.inst)
            original_data = self.data
            recorder = RecordingData(original_data)
            self.data = recorder
            try:
                result = self._run()
                if (getattr(original_data, "requires_preflight", False)
                        and self.config.include_funding and self.config.inst.endswith("-SWAP")):
                    result.data_summary["funding_verified"] = True
                result.input_snapshot = recorder.snapshot(self.config)
            finally:
                self.data = original_data
            result.trade_events = log.events[start:]
            return result

    def _run(self) -> BacktestResult:
        started = perf_counter()
        cfg = self.config

        # 1. 静态检查：策略不得读取真实时间/联网
        validate_strategy_source(type(self.strategy))
        try:
            strategy_source = inspect.getsource(type(self.strategy))
        except (OSError, TypeError):
            # Notebook/交互式定义可能取不到源码；只影响报告里的哈希，不影响回测。
            strategy_source = None

        # 2. 数据
        preflight = getattr(self.data, "requires_preflight", False)
        instrument = self.data.instrument(cfg.inst) if preflight else None
        if instrument is not None:
            check_listing(instrument, cfg.start)
        fetch = getattr(self.data, "execution_bars", None)
        execution = (
            fetch(cfg.inst, cfg.start, cfg.end) if fetch and cfg.execution_mode != "bar" else None
        )
        if execution is not None:
            from .replay import run_minute

            result = run_minute(self, execution, started, strategy_source, instrument)
            result.strategy_path = _strategy_path(self.strategy)
            return result
        if cfg.execution_mode == "minute" or cfg.mark_price_mode == "required":
            raise ValueError("严格回放需要完整 1m 成交行情及独立标记价格")
        raw = self.data.bars(cfg.inst, cfg.start, cfg.end, cfg.timeframe)
        if getattr(raw, "inst", cfg.inst) != cfg.inst:
            raise ValueError("数据源返回了其他品种的行情")
        source_period = getattr(raw, "timeframe", cfg.timeframe)
        if timeframe_minutes(source_period) != timeframe_minutes(cfg.timeframe) or calendar_kind(
            source_period
        ) != calendar_kind(cfg.timeframe):
            raise ValueError("数据源返回的 K 线周期与请求不一致")
        bars = BarSeries(
            cfg.inst,
            cfg.timeframe,
            (
                b
                for b in raw
                if b.is_closed and cfg.start <= b.ts and shift_open(b.ts, cfg.timeframe) <= cfg.end
            ),
        )
        if preflight:
            check_prices(cfg, bars, cfg.timeframe)
        if len(bars) == 0:
            raise ValueError(f"{cfg.inst} 在 {cfg.start}~{cfg.end} 没有完整收盘的 K 线")
        inst = instrument or self.data.instrument(cfg.inst)

        gaps = bars.gaps()
        gap_at = {idx: (s, e, n) for s, e, n, idx in gaps}

        # 3. 账户
        tiers = {}
        if cfg.use_position_tiers and inst.is_swap:
            try:
                rows = self.data.position_tiers(cfg.inst)
            except AttributeError:
                rows = []  # 假数据源没实现这个接口
            if rows:
                tiers[cfg.inst] = rows

        from .usdt import UsdtBacktestBroker

        broker = (UsdtBacktestBroker if cfg.order_unit == "USDT" else BacktestBroker)(
            {inst.inst_id: inst},
            cfg.initial_cash,
            fees=cfg.fees,
            slippage_bps=cfg.slippage_bps,
            participation_cap=cfg.participation_cap,
            leverage=cfg.leverage,
            maintenance_margin_ratio=cfg.maintenance_margin_ratio,
            tiers=tiers,
            allow_liquidation=cfg.allow_liquidation,
        )
        ctx = Context(broker)
        ctx._set_now(cfg.start, cfg.initial_cash)

        # 4. 资金费率（只有永续才有）
        fundings = []
        if cfg.include_funding and inst.is_swap:
            fundings = normalize_funding(
                f
                for f in self.data.funding(cfg.inst, cfg.start, cfg.end)
                if cfg.start <= f.ts < cfg.end
            )
        if preflight:
            check_funding(self.data, cfg, fundings)
        fidx = 0

        self.strategy.on_start(ctx)

        marks = {cfg.inst: bars[0].open}
        equity_curve: list[EquityPoint] = []
        liquidated = False
        simulation_started = perf_counter()
        funding_approximations = 0
        processed_until = cfg.start

        def notify_fill(fill):
            from .run_logging import record_fill

            ctx._set_now(fill.ts, broker.equity({cfg.inst: fill.px}))
            record_fill(ctx, fill)
            self.strategy.on_fill(ctx, fill)

        def settle(funding, fallback, *, at_open=False):
            nonlocal funding_approximations, processed_until
            processed_until = funding.ts
            price = fallback
            if not at_open and broker.position(cfg.inst).sz:
                fetch = getattr(self.data, "funding_price", None)
                observed = fetch(cfg.inst, funding.ts) if fetch is not None else None
                if observed is None:
                    funding_approximations += 1
                else:
                    price = observed
            marks[cfg.inst] = price
            paid = broker.apply_funding(cfg.inst, funding.rate, price)
            ctx._set_now(funding.ts, broker.equity(marks))
            from .run_logging import record

            if paid:
                record("funding", funding.ts, inst=cfg.inst, rate=funding.rate,
                       payment=paid, price=price, cash=broker.cash)
            self.strategy.on_funding(ctx, funding.rate, paid)
            broker.check_liquidation(marks, funding.ts, on_fill=notify_fill)

        for idx, bar in enumerate(bars):
            processed_until = bar.ts
            previous_price = marks[cfg.inst]
            marks[cfg.inst] = bar.open
            ctx._set_now(bar.ts, broker.equity(marks))
            try:
                # 同时刻资金费先于开盘交易；缺口期间不使用未来开盘价估算过去资金费。
                while fidx < len(fundings) and fundings[fidx].ts <= bar.ts:
                    f = fundings[fidx]
                    fidx += 1
                    settle(
                        f, bar.open if f.ts == bar.ts else previous_price, at_open=f.ts == bar.ts
                    )
                marks[cfg.inst] = bar.open
                processed_until = bar.ts
                broker.check_liquidation(marks, bar.ts, on_fill=notify_fill)
                ctx._set_now(bar.ts, broker.equity(marks))
                broker.process_bar(cfg.inst, bar, on_fill=notify_fill)

                # 最后一根也必须结算内部的全部资金费，不能等到下一根才处理。
                end = shift_open(bar.ts, cfg.timeframe)
                while fidx < len(fundings) and fundings[fidx].ts < end:
                    f = fundings[fidx]
                    fidx += 1
                    settle(f, bar.open)
                marks[cfg.inst] = bar.close
                processed_until = end
                broker.check_liquidation(marks, bar.ts, on_fill=notify_fill)
            except Liquidation:
                liquidated = True
                equity_curve.append(
                    EquityPoint(
                        min(bar.ts, processed_until),
                        broker.equity(marks),
                        broker.cash,
                        ZERO,
                        marks[cfg.inst],
                    )
                )
                break

            eq = broker.equity(marks)
            ctx._set_now(bar.ts, eq)
            equity_curve.append(
                EquityPoint(bar.ts, eq, broker.cash, broker.position(cfg.inst).sz, bar.close)
            )

            # (e) 缺口通知（不填假数据）
            if idx in gap_at:
                s, e, n = gap_at[idx]
                self.strategy.on_data_gap(ctx, s, e, n)

            # (f) 派发 BAR —— 策略在这里下的单，最早下一根成交
            self.strategy.on_bar(ctx, bar)

        # 结束时按最后状态刷新一次上下文，再给策略收尾机会
        if equity_curve:
            ctx._set_now(equity_curve[-1].ts, equity_curve[-1].equity)
        self.strategy.on_end(ctx)
        from .run_logging import record_order

        for order in [*broker.orders.values(), *broker.rejected]:
            record_order(order)

        result = BacktestResult(
            config=cfg,
            equity=equity_curve,
            fills=broker.fills,
            rejected=broker.rejected,
            gaps=gaps,
            liquidated=liquidated,
            data_summary={
                "bars": len(equity_curve),
                "first_ts": int(equity_curve[0].ts.timestamp()),
                "last_ts": int(equity_curve[-1].ts.timestamp()),
                "skipped": len(raw) - len(bars),
                "funding_records": fidx,
                "tier_records": len(tiers.get(cfg.inst, [])),
                "available_bars": len(bars),
                "available_funding_records": len(fundings),
                "funding_price_approximations": funding_approximations,
                "coverage_end": int(processed_until.timestamp()),
            },
            strategy_source=strategy_source,
            strategy_path=_strategy_path(self.strategy),
            orders=list(broker.orders.values()),
            replay_bars=bars,
        )
        statistics_started = perf_counter()
        result.metrics = metrics.compute(
            equity_curve,
            broker,
            cfg.initial_cash,
            _bars_per_year(cfg.timeframe),
            coverage_end=processed_until,
        )
        finished = perf_counter()
        result.timings = {
            "load_ms": (simulation_started - started) * 1000,
            "simulation_ms": (statistics_started - simulation_started) * 1000,
            "statistics_ms": (finished - statistics_started) * 1000,
            "engine_ms": (finished - started) * 1000,
            "bars_per_second": len(equity_curve) / max(finished - simulation_started, 1e-9),
        }
        return result


def _bars_per_year(timeframe: str) -> float:
    from .timeframes import periods_per_year

    return periods_per_year(timeframe)
